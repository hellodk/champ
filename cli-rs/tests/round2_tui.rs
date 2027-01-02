#![cfg(feature = "tui")]

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc};

use champ_cli_rs::agent::llm::LlmEndpoint;
use champ_cli_rs::agent::providers::{detect_capabilities, ProviderKind};
use champ_cli_rs::agent::tool_preview::ApprovalRequest;
use champ_cli_rs::agent::AgentRuntimeContext;
use champ_cli_rs::lsp_manager::{LspServerState, LspServerStatus};
use champ_cli_rs::mcp_client::McpServerStatus;
use champ_cli_rs::tui::render::{draw_ui, wrapped_line_count};
use champ_cli_rs::tui::state::{
    format_lsp_details, format_lsp_summary, format_mcp_summary, tail_chars, EndpointModalMode,
    EndpointRow, ModelChoiceInfo, OverlayModal, PendingApprovalState, SessionRow, TranscriptKind,
    TuiState, TuiTheme, WorkerCmd, WorkerEvent,
};
use champ_cli_rs::tui::worker::{repl_prompt_approval, repl_prompt_ask_user};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::backend::TestBackend;
use ratatui::text::Line;
use ratatui::Terminal;

fn temp_ws(name: &str) -> PathBuf {
    let ws = std::env::temp_dir().join(format!("champ-r2-tui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&ws);
    std::fs::create_dir_all(&ws).unwrap();
    ws
}

async fn make_state(ws: &std::path::Path) -> TuiState {
    let ep = LlmEndpoint {
        id: "ep-main".into(),
        name: "Ollama".into(),
        kind: ProviderKind::Ollama,
        base_url: "http://127.0.0.1:11434".into(),
        model: "llama3.2".into(),
        api_key: None,
        capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
    };
    let ctx = AgentRuntimeContext::new(ws, ep, false, false).await;
    let mut st = TuiState::new(ws, &ctx, TuiTheme::Dark);
    st.modal = OverlayModal::None;
    st
}

fn buffer_text(term: &Terminal<TestBackend>) -> String {
    let buf = term.backend().buffer();
    let mut s = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            s.push_str(buf[(x, y)].symbol());
        }
        s.push('\n');
    }
    s
}

#[tokio::test]
async fn wrapped_transcript_scroll_and_empty_line_prefixes() {
    let ws = temp_ws("wrap-scroll");
    let mut st = make_state(&ws).await;
    st.transcript.clear();

    // Empty item and multi-line item with blank interior line
    st.push_item(TranscriptKind::User, "");
    st.push_item(TranscriptKind::Assistant, "alpha\n\nomega");
    let long_msg = "word ".repeat(35);
    st.push_item(TranscriptKind::User, long_msg.trim());

    let lines = vec![
        Line::raw("You: "),
        Line::raw(""),
        Line::raw("Champ: alpha"),
        Line::raw(""),
        Line::raw("  omega"),
        Line::raw(""),
        Line::raw(format!("You: {}", long_msg.trim())),
        Line::raw(""),
    ];
    let wrapped = wrapped_line_count(&lines, 40);
    assert!(
        wrapped > lines.len(),
        "expected wrapped rows ({wrapped}) > logical lines ({})",
        lines.len()
    );

    let mut term = Terminal::new(TestBackend::new(60, 16)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let bottom_view = buffer_text(&term);
    assert!(bottom_view.contains("word word"));

    // Scroll up past top should clamp safely and reveal earlier transcript content (v8: no You:/Champ: prefixes)
    st.scroll_from_bottom = u16::MAX;
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let top_view = buffer_text(&term);
    assert!(!top_view.contains("You:"));
    assert!(!top_view.contains("Champ:"));
    assert!(top_view.contains("alpha"));
    assert!(top_view.contains("omega"), "top_view=\n{top_view}");

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn slash_finished_does_not_clear_busy_and_mutating_slash_blocked_when_busy() {
    let ws = temp_ws("slash-busy");
    let mut st = make_state(&ws).await;
    let (tx, rx) = mpsc::channel();
    let abort = Arc::new(AtomicBool::new(false));

    st.submit_text("run long task", &tx, &abort);
    assert!(st.busy);
    let _ = rx.try_recv().unwrap();

    st.apply_worker_event(WorkerEvent::Delta("partial ".into()));
    st.apply_worker_event(WorkerEvent::SlashFinished {
        provider: "ollama".into(),
        model: "llama3.2".into(),
        context_window: 128_000,
        tokens_est: 42,
        mode_label: "supervised".into(),
        route_label: String::new(),
    });
    assert!(
        st.busy,
        "SlashFinished must never clear active turn busy flag"
    );
    assert_eq!(st.streaming_buf, "partial ");

    for cmd in [
        "/compact",
        "/rewind",
        "/session s1",
        "/mode autonomous",
        "/skill deploy",
    ] {
        st.submit_text(cmd, &tx, &abort);
        assert!(
            rx.try_recv().is_err(),
            "mutating command {cmd} must not dispatch while busy"
        );
    }
    let blocked_notices = st
        .transcript
        .iter()
        .filter(|t| t.kind == TranscriptKind::System && t.text.contains("while a turn is active"))
        .count();
    assert_eq!(blocked_notices, 5);

    // /model while busy queues cleanly instead of blocking or dispatching mid-stream
    st.submit_text("/model qwen2.5", &tx, &abort);
    assert!(
        rx.try_recv().is_err(),
        "/model must queue rather than dispatching mid-stream while busy"
    );
    assert_eq!(
        st.pending_model_switch.as_ref().map(|(_, t)| t.as_str()),
        Some("qwen2.5")
    );
    assert!(st
        .transcript
        .iter()
        .any(|t| t.kind == TranscriptKind::System && t.text.contains("Queued model switch")));

    // Non-mutating /help still dispatches cleanly
    st.submit_text("/help", &tx, &abort);
    assert!(matches!(rx.try_recv().unwrap(), WorkerCmd::Slash(s) if s == "/help"));

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn turn_finished_preserves_streamed_text_and_error_or_cancel_message() {
    let ws = temp_ws("turn-finish-drop");
    let mut st = make_state(&ws).await;

    st.busy = true;
    st.apply_worker_event(WorkerEvent::Delta("partial output before crash".into()));
    st.apply_worker_event(WorkerEvent::TurnFinished {
        ok: false,
        cancelled: false,
        message: "HTTP 502 upstream failure".into(),
        provider: "ollama".into(),
        model: "llama3.2".into(),
        context_window: 128_000,
        tokens_est: 50,
        mode_label: "supervised".into(),
        route_label: String::new(),
    });
    assert!(!st.busy);
    assert!(st
        .transcript
        .iter()
        .any(|t| t.kind == TranscriptKind::Assistant && t.text == "partial output before crash"));
    assert!(st
        .transcript
        .iter()
        .any(|t| t.kind == TranscriptKind::Error && t.text == "HTTP 502 upstream failure"));

    st.busy = true;
    st.apply_worker_event(WorkerEvent::Delta("streamed before abort".into()));
    st.apply_worker_event(WorkerEvent::TurnFinished {
        ok: false,
        cancelled: true,
        message: "Turn cancelled.".into(),
        provider: "ollama".into(),
        model: "llama3.2".into(),
        context_window: 128_000,
        tokens_est: 55,
        mode_label: "supervised".into(),
        route_label: String::new(),
    });
    assert!(st
        .transcript
        .iter()
        .any(|t| t.kind == TranscriptKind::Assistant && t.text == "streamed before abort"));
    assert!(st
        .transcript
        .iter()
        .any(|t| t.kind == TranscriptKind::System && t.text == "Turn cancelled."));

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn repl_prompt_helpers_handle_approval_and_ask_user() {
    let req = ApprovalRequest::new(
        "write_file",
        &serde_json::json!({"path": "a.rs"}),
        "supervised",
        None,
    );

    let mut out = Vec::new();
    assert_eq!(
        repl_prompt_approval(&req, &mut Cursor::new(b"y\n".as_slice()), &mut out),
        (true, false)
    );
    assert_eq!(
        repl_prompt_approval(&req, &mut Cursor::new(b"a\n".as_slice()), &mut out),
        (true, true)
    );
    assert_eq!(
        repl_prompt_approval(&req, &mut Cursor::new(b"n\n".as_slice()), &mut out),
        (false, false)
    );
    assert_eq!(
        repl_prompt_approval(&req, &mut Cursor::new(b"\n".as_slice()), &mut out),
        (false, false)
    );
    assert_eq!(
        repl_prompt_approval(&req, &mut Cursor::new(b"".as_slice()), &mut out),
        (false, false)
    );

    let opts = vec!["optA".into(), "optB".into()];
    assert_eq!(
        repl_prompt_ask_user(
            "Pick?",
            &opts,
            &mut Cursor::new(b"custom\n".as_slice()),
            &mut out
        ),
        Some("custom".into())
    );
    assert_eq!(
        repl_prompt_ask_user("Pick?", &opts, &mut Cursor::new(b"\n".as_slice()), &mut out),
        Some("optA".into())
    );
    assert_eq!(
        repl_prompt_ask_user("Pick?", &[], &mut Cursor::new(b"\n".as_slice()), &mut out),
        None
    );
    assert_eq!(
        repl_prompt_ask_user("Pick?", &opts, &mut Cursor::new(b"".as_slice()), &mut out),
        None
    );
}

#[tokio::test]
async fn scrollable_modals_and_searchable_model_picker() {
    let ws = temp_ws("modals-filter");
    let mut st = make_state(&ws).await;
    let (tx, rx) = mpsc::channel();
    let abort = Arc::new(AtomicBool::new(false));

    st.model_infos = (0..30)
        .map(|i| ModelChoiceInfo {
            display: format!("ollama · model-{i:02}"),
            provider: if i == 25 {
                "anthropic".into()
            } else {
                "ollama".into()
            },
            model: if i == 0 {
                "llama3.2".into()
            } else {
                format!("model-{i:02}")
            },
            detail_id: format!("ep-{i:02}"),
            endpoint_name: if i == 25 {
                "Anthropic Cloud".into()
            } else {
                format!("Local Ollama {i:02}")
            },
            base_url: if i == 25 {
                "https://api.anthropic.com".into()
            } else {
                "http://localhost:11434".into()
            },
            capabilities: vec!["tools".into()],
        })
        .collect();
    st.available_sessions = (0..30)
        .map(|i| SessionRow {
            id: format!("sess-{i:02}"),
            label: format!("sess-{i:02} · {i} msgs"),
            created_at: None,
            last_activity_at: 0,
            model: None,
            messages: i,
            checkpoints: 0,
            preview: None,
            stale: false,
            path: ws
                .join(".champ")
                .join("sessions")
                .join(format!("sess-{i:02}.jsonl")),
        })
        .collect();

    // ModelPicker scrolls to item 25 in a small viewport
    st.modal = OverlayModal::ModelPicker {
        cursor: 0,
        filter: String::new(),
    };
    for _ in 0..25 {
        st.handle_key(KeyEvent::from(KeyCode::Down), &tx, &abort);
    }
    let mut term = Terminal::new(TestBackend::new(90, 18)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let mp_buf = buffer_text(&term);
    assert!(mp_buf.contains("model-25"), "buf={mp_buf}");
    assert!(mp_buf.contains("▶ "));

    // Filter by endpoint id / friendly name / provider / model and select
    for c in "ep-25".chars() {
        st.handle_key(KeyEvent::from(KeyCode::Char(c)), &tx, &abort);
    }
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let filtered_buf = buffer_text(&term);
    assert!(
        filtered_buf.contains("Anthropic Cloud"),
        "buf={filtered_buf}"
    );
    assert!(filtered_buf.contains("model-25"), "buf={filtered_buf}");
    assert!(!filtered_buf.contains("model-01"), "buf={filtered_buf}");

    st.handle_key(KeyEvent::from(KeyCode::Enter), &tx, &abort);
    assert_eq!(st.modal, OverlayModal::None);
    assert!(matches!(rx.try_recv().unwrap(), WorkerCmd::Slash(s) if s == "/model ep-25/model-25"));

    // Fallback when detail_id is empty -> provider/model
    st.model_infos.push(ModelChoiceInfo {
        display: "openai · gpt-4o".into(),
        provider: "openai".into(),
        model: "gpt-4o".into(),
        detail_id: String::new(),
        endpoint_name: "OpenAI".into(),
        base_url: "https://api.openai.com/v1".into(),
        capabilities: vec!["tools".into(), "vision".into()],
    });
    st.modal = OverlayModal::ModelPicker {
        cursor: 0,
        filter: "gpt-4o".into(),
    };
    st.handle_key(KeyEvent::from(KeyCode::Enter), &tx, &abort);
    assert!(matches!(rx.try_recv().unwrap(), WorkerCmd::Slash(s) if s == "/model openai/gpt-4o"));

    // Sessions modal scrolls to item 25 in small viewport
    st.modal = OverlayModal::Sessions { cursor: 0 };
    for _ in 0..25 {
        st.handle_key(KeyEvent::from(KeyCode::Down), &tx, &abort);
    }
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let sess_buf = buffer_text(&term);
    assert!(sess_buf.contains("sess-25"));

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn live_lsp_mcp_sync_and_unshadowed_slash_commands() {
    let ws = temp_ws("lsp-mcp-sync");
    let mut st = make_state(&ws).await;
    let (tx, rx) = mpsc::channel();
    let abort = Arc::new(AtomicBool::new(false));

    let mcp_stats = vec![
        McpServerStatus {
            name: "gh".into(),
            transport: "stdio".into(),
            connected: true,
            tool_count: 5,
            resource_count: 0,
            prompt_count: 0,
            error: None,
        },
        McpServerStatus {
            name: "db".into(),
            transport: "http".into(),
            connected: false,
            tool_count: 0,
            resource_count: 0,
            prompt_count: 0,
            error: Some("conn refused".into()),
        },
    ];
    let lsp_stats = vec![
        LspServerStatus {
            id: "rust".into(),
            command: "rust-analyzer".into(),
            running: true,
            state: LspServerState::Ready,
            root: Some(".".into()),
            diagnostics_files: 2,
            error: None,
        },
        LspServerStatus {
            id: "ts".into(),
            command: "typescript-language-server".into(),
            running: false,
            state: LspServerState::Unhealthy,
            root: None,
            diagnostics_files: 0,
            error: Some("not installed".into()),
        },
    ];

    st.apply_worker_event(WorkerEvent::IntegrationsSync {
        mcp_summary: format_mcp_summary(&mcp_stats),
        lsp_summary: format_lsp_summary(&lsp_stats),
        mcp_details: vec!["gh [stdio] connected (5 tools)".into()],
        lsp_details: format_lsp_details(&lsp_stats),
    });
    assert_ne!(st.lsp_summary, "lazy");
    assert_eq!(st.lsp_summary, "1/2 running (1 err)");
    assert_eq!(st.mcp_summary, "1/2 connected (1 err)");

    // /lsp and /mcp are no longer shadowed into only opening Integrations modal
    st.submit_text("/lsp", &tx, &abort);
    assert_eq!(st.modal, OverlayModal::None);
    assert!(matches!(rx.try_recv().unwrap(), WorkerCmd::Slash(s) if s == "/lsp"));

    st.submit_text("/mcp", &tx, &abort);
    assert_eq!(st.modal, OverlayModal::None);
    assert!(matches!(rx.try_recv().unwrap(), WorkerCmd::Slash(s) if s == "/mcp"));

    // F4 opens Integrations modal with per-server rows and triggers SyncIntegrations
    st.handle_key(KeyEvent::from(KeyCode::F(4)), &tx, &abort);
    assert_eq!(st.modal, OverlayModal::Integrations);
    assert!(matches!(
        rx.try_recv().unwrap(),
        WorkerCmd::SyncIntegrations
    ));

    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let buf = buffer_text(&term);
    assert!(buf.contains("1/2 running (1 err)"));
    assert!(buf.contains("rust-analyzer"));
    assert!(buf.contains("not installed"));

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn multiline_history_paste_question_autocomplete_and_allowlist_separation() {
    let ws = temp_ws("ux-details");
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::write(ws.join("src/main.rs"), "fn main() {}\n").unwrap();

    let ep = LlmEndpoint {
        id: "ep-main".into(),
        name: "Ollama".into(),
        kind: ProviderKind::Ollama,
        base_url: "http://127.0.0.1:11434".into(),
        model: "llama3.2".into(),
        api_key: None,
        capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
    };
    let ctx = AgentRuntimeContext::new(&ws, ep, false, false).await;

    let mut st = {
        let _guard = champ_cli_rs::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev_trust = std::env::var("CHAMP_TRUST_WORKSPACE").ok();
        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
        champ_cli_rs::allowlist::add_tool(&ws, "read_file").unwrap();
        let mut st = TuiState::new(&ws, &ctx, TuiTheme::Dark);
        st.modal = OverlayModal::None;
        if let Some(v) = prev_trust {
            std::env::set_var("CHAMP_TRUST_WORKSPACE", v);
        } else {
            std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        }
        st
    };
    let (tx, rx) = mpsc::channel();
    let abort = Arc::new(AtomicBool::new(false));

    assert!(st.persistent_allowed_tools.contains("read_file"));
    assert!(!st.session_allowed_tools.contains("read_file"));

    // /settings and /sessions listed in slash commands
    let cmds = st.list_slash_commands("");
    assert!(cmds.iter().any(|(c, _)| c == "/settings"));
    assert!(cmds.iter().any(|(c, _)| c == "/sessions"));

    // @ autocomplete closes after trailing whitespace
    st.input = "@main".into();
    st.cursor_pos = st.input.len();
    assert!(!st.active_autocomplete().is_empty());
    st.handle_key(KeyEvent::from(KeyCode::Char(' ')), &tx, &abort);
    assert!(st.active_autocomplete().is_empty());

    // Delete key & filtering Ctrl/Alt from Char(c)
    st.input = "abc".into();
    st.cursor_pos = 1;
    st.handle_key(KeyEvent::from(KeyCode::Delete), &tx, &abort);
    assert_eq!(st.input, "ac");
    st.handle_key(
        KeyEvent::new(KeyCode::Char('z'), KeyModifiers::ALT),
        &tx,
        &abort,
    );
    assert_eq!(st.input, "ac");

    // Shift+Enter multiline + paste + prompt history
    st.input.clear();
    st.cursor_pos = 0;
    st.handle_paste("line one\r\nline two");
    assert_eq!(st.input, "line one\nline two");
    st.handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT),
        &tx,
        &abort,
    );
    assert_eq!(st.input, "line one\nline two\n");
    st.handle_key(KeyEvent::from(KeyCode::Char('3')), &tx, &abort);
    st.handle_key(KeyEvent::from(KeyCode::Enter), &tx, &abort);
    let _ = rx.try_recv().unwrap(); // Prompt
    st.apply_worker_event(WorkerEvent::TurnFinished {
        ok: true,
        cancelled: false,
        message: "ok".into(),
        provider: "ollama".into(),
        model: "llama3.2".into(),
        context_window: 128_000,
        tokens_est: 10,
        mode_label: "supervised".into(),
        route_label: String::new(),
    });

    // History Up/Down preserves draft
    st.handle_key(KeyEvent::from(KeyCode::Char('d')), &tx, &abort);
    st.handle_key(KeyEvent::from(KeyCode::Up), &tx, &abort);
    assert_eq!(st.input, "line one\nline two\n3");
    // Up inside multiline moves up lines first before cycling history
    st.handle_key(KeyEvent::from(KeyCode::Up), &tx, &abort);
    st.handle_key(KeyEvent::from(KeyCode::Up), &tx, &abort);
    // Down back down to draft
    for _ in 0..4 {
        st.handle_key(KeyEvent::from(KeyCode::Down), &tx, &abort);
    }
    assert_eq!(st.input, "d");

    // Trailing 120 chars of reasoning_buf
    let long_reason = format!("START_{}_END", "x".repeat(150));
    assert!(tail_chars(&long_reason, 120).ends_with("_END"));
    assert!(!tail_chars(&long_reason, 120).contains("START_"));

    // Ctrl+E cycles multiple tool cards
    st.apply_worker_event(WorkerEvent::ToolStart {
        id: "t1".into(),
        name: "read_file".into(),
        summary: "{}".into(),
        path: None,
    });
    st.apply_worker_event(WorkerEvent::ToolStart {
        id: "t2".into(),
        name: "grep_search".into(),
        summary: "{}".into(),
        path: None,
    });
    let ctrl_e = KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL);
    st.handle_key(ctrl_e, &tx, &abort);
    assert_eq!(st.expanded_tool, Some(1));
    st.handle_key(ctrl_e, &tx, &abort);
    assert_eq!(st.expanded_tool, Some(0));

    // PendingQuestion keeps dedicated answer/cursor, does not clobber st.input,
    // and renders ABOVE expanded_tool!
    st.input = "keep my draft".into();
    st.cursor_pos = st.input.len();
    let (qtx, qrx) = mpsc::channel();
    st.apply_worker_event(WorkerEvent::AskUserRequest {
        question: "Which target?".into(),
        options: vec!["dev".into()],
        reply: qtx,
    });
    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let q_buf = buffer_text(&term);
    assert!(
        q_buf.contains("Question from Agent"),
        "Question modal must render above expanded_tool"
    );

    st.handle_key(KeyEvent::from(KeyCode::Char('p')), &tx, &abort);
    st.handle_key(KeyEvent::from(KeyCode::Char('r')), &tx, &abort);
    st.handle_key(KeyEvent::from(KeyCode::Char('o')), &tx, &abort);
    st.handle_key(KeyEvent::from(KeyCode::Char('d')), &tx, &abort);
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let q_cur = term.get_cursor_position().unwrap();
    // Cursor must be positioned inside the centered Question popup (well above the bottom prompt bar at y=27..29)
    assert!(
        q_cur.y < 25,
        "cursor must be inside Question modal, got y={}",
        q_cur.y
    );
    assert_eq!(st.input, "keep my draft");
    st.handle_key(KeyEvent::from(KeyCode::Enter), &tx, &abort);
    assert_eq!(qrx.recv().unwrap().as_deref(), Some("prod"));
    assert_eq!(st.input, "keep my draft");

    // Ephemeral session allow cleared on /mode switch, persistent allow preserved,
    // and Approval modal renders ABOVE expanded_tool
    let (atx, _arx) = mpsc::channel();
    st.apply_worker_event(WorkerEvent::ApprovalRequest {
        request: ApprovalRequest::new("write_file", &serde_json::json!({}), "test", None),
        reply: atx,
    });
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let app_buf = buffer_text(&term);
    assert!(
        app_buf.contains("Approval Required"),
        "Approval modal must render above expanded_tool"
    );

    st.handle_key(KeyEvent::from(KeyCode::Char('a')), &tx, &abort);
    let _ = rx.try_recv().unwrap(); // /allow-session write_file
    assert!(st.session_allowed_tools.contains("write_file"));

    st.submit_text("/mode autonomous", &tx, &abort);
    let _ = rx.try_recv().unwrap();
    assert!(!st.session_allowed_tools.contains("write_file"));
    assert!(st.persistent_allowed_tools.contains("read_file"));

    // Ctrl+L resets consistently and emits /clear
    st.expanded_tool = None;
    st.handle_key(
        KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL),
        &tx,
        &abort,
    );
    assert!(st.transcript.is_empty());
    assert!(st.tool_records.is_empty());
    assert!(matches!(rx.try_recv().unwrap(), WorkerCmd::Slash(s) if s == "/clear"));

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn windows_key_release_ignored_utf8_cursor_and_jobs_scroll() {
    use crossterm::event::KeyEventKind;

    let ws = temp_ws("release-utf8-jobs");
    let ep = LlmEndpoint {
        id: "ep-main".into(),
        name: "Ollama".into(),
        kind: ProviderKind::Ollama,
        base_url: "http://127.0.0.1:11434".into(),
        model: "llama3.2".into(),
        api_key: None,
        capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
    };
    let ctx = AgentRuntimeContext::new(&ws, ep, false, false).await;
    let mut st = TuiState::new(&ws, &ctx, TuiTheme::Dark);
    st.modal = OverlayModal::None;
    let (tx, _rx) = mpsc::channel();
    let abort = Arc::new(AtomicBool::new(false));

    // Windows crossterm emits Release alongside Press; Release must be ignored.
    let mut release_a = KeyEvent::from(KeyCode::Char('a'));
    release_a.kind = KeyEventKind::Release;
    st.handle_key(KeyEvent::from(KeyCode::Char('a')), &tx, &abort);
    st.handle_key(release_a, &tx, &abort);
    assert_eq!(st.input, "a");

    // UTF-8 multibyte paste & Left/Right cursor navigation must stay on char boundaries.
    st.handle_paste("é🚀");
    assert_eq!(st.input, "aé🚀");
    st.handle_key(KeyEvent::from(KeyCode::Left), &tx, &abort);
    st.handle_key(KeyEvent::from(KeyCode::Char('x')), &tx, &abort);
    assert_eq!(st.input, "aéx🚀");

    // Jobs modal viewport scrolling keeps selected cursor inside visible rows.
    for i in 0..24 {
        let job = champ_cli_rs::agent::jobs::JobManager::global()
            .start(&ws, &format!("echo jobtag-{i:02}"))
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let completed = champ_cli_rs::agent::jobs::JobManager::global()
                    .list(Some(&ws))
                    .iter()
                    .any(|row| row.id == job.id && row.status != "running");
                if completed {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("background job should finish before starting the next one");
    }
    let rows = champ_cli_rs::agent::jobs::JobManager::global().list(Some(&ws));
    assert!(rows.len() >= 24);
    st.handle_key(KeyEvent::from(KeyCode::F(7)), &tx, &abort);
    for _ in 0..20 {
        st.handle_key(KeyEvent::from(KeyCode::Down), &tx, &abort);
    }
    let mut term = Terminal::new(TestBackend::new(90, 20)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let buf = buffer_text(&term);
    let expected_job_id = &rows[20].id;
    assert!(
        buf.contains(expected_job_id),
        "expected scrolled row ({expected_job_id}) in viewport, got:\n{buf}"
    );
    let _ = champ_cli_rs::agent::jobs::JobManager::global().kill_workspace(&ws);

    // Allowlist write failure surfaces a visible transcript notice instead of silently dropping.
    let (atx, _arx) = mpsc::channel();
    std::fs::create_dir_all(ws.join(".champ/allowlist.json")).unwrap();
    st.apply_worker_event(WorkerEvent::ApprovalRequest {
        request: ApprovalRequest::new("bash", &serde_json::json!({}), "test", None),
        reply: atx,
    });
    st.handle_key(KeyEvent::from(KeyCode::Char('A')), &tx, &abort);
    assert!(st
        .transcript
        .iter()
        .any(|it| it.text.contains("failed to persist allow rule")));

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn endpoints_modal_navigates_and_renders_all_modes() {
    let ws = temp_ws("endpoints");
    let mut st = make_state(&ws).await;
    let (tx, _rx) = mpsc::channel();
    let abort = Arc::new(AtomicBool::new(false));
    st.available_endpoints = vec![EndpointRow {
        id: "ep-1".into(),
        name: "Local Ollama".into(),
        provider: "ollama".into(),
        base_url: "http://127.0.0.1:11434".into(),
        enabled: true,
        credential_label: "none".into(),
        model_count: 2,
    }];
    st.modal = OverlayModal::Endpoints(Box::new(EndpointModalMode::List { cursor: 0 }));

    let backend = TestBackend::new(100, 30);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();

    // Enter Edit mode
    st.handle_key(KeyEvent::from(KeyCode::Enter), &tx, &abort);
    assert!(matches!(
        st.modal,
        OverlayModal::Endpoints(ref m) if matches!(**m, EndpointModalMode::Edit { .. })
    ));
    term.draw(|f| draw_ui(f, &mut st)).unwrap();

    // Esc returns to List, 'd' opens ConfirmDelete
    st.handle_key(KeyEvent::from(KeyCode::Esc), &tx, &abort);
    assert!(matches!(
        st.modal,
        OverlayModal::Endpoints(ref m) if matches!(**m, EndpointModalMode::List { .. })
    ));
    st.handle_key(KeyEvent::from(KeyCode::Char('d')), &tx, &abort);
    assert!(matches!(
        st.modal,
        OverlayModal::Endpoints(ref m) if matches!(**m, EndpointModalMode::ConfirmDelete { .. })
    ));
    term.draw(|f| draw_ui(f, &mut st)).unwrap();

    // 'n' cancels back to List, Esc closes modal
    st.handle_key(KeyEvent::from(KeyCode::Char('n')), &tx, &abort);
    assert!(matches!(
        st.modal,
        OverlayModal::Endpoints(ref m) if matches!(**m, EndpointModalMode::List { .. })
    ));
    st.handle_key(KeyEvent::from(KeyCode::Esc), &tx, &abort);
    assert_eq!(st.modal, OverlayModal::None);

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn modals_render_with_active_light_and_dark_theme_background() {
    // Theme bg assertions require colors; agent hosts often set NO_COLOR globally.
    let saved_no_color = std::env::var_os("NO_COLOR");
    std::env::remove_var("NO_COLOR");
    let ws = temp_ws("theme-consistency");
    let mut st = make_state(&ws).await;
    let modals = vec![
        OverlayModal::ModelPicker {
            cursor: 0,
            filter: String::new(),
        },
        OverlayModal::Settings { cursor: 0 },
        OverlayModal::Sessions { cursor: 0 },
        OverlayModal::Integrations,
        OverlayModal::Plan,
        OverlayModal::Details,
        OverlayModal::Jobs { cursor: 0 },
        OverlayModal::Doctor,
        OverlayModal::Audit,
        OverlayModal::Logs,
        OverlayModal::Policy,
        OverlayModal::RoutingExplain,
        OverlayModal::Endpoints(Box::new(EndpointModalMode::List { cursor: 0 })),
        OverlayModal::ActionPalette {
            cursor: 0,
            filter: String::new(),
        },
        OverlayModal::KeybindingsHelp,
    ];

    for theme in [TuiTheme::Light, TuiTheme::Dark] {
        st.theme = theme;
        let expected_bg = theme.llm_card_bg();
        for modal in &modals {
            st.modal = modal.clone();
            let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
            term.draw(|f| draw_ui(f, &mut st)).unwrap();
            let cell = &term.backend().buffer()[(50, 15)];
            assert_eq!(
                cell.bg, expected_bg,
                "modal {modal:?} in theme {theme:?} center bg mismatch"
            );
        }
    }

    if let Some(v) = saved_no_color {
        std::env::set_var("NO_COLOR", v);
    } else {
        std::env::remove_var("NO_COLOR");
    }
    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn prompt_queue_dispatches_fifo_and_respects_cancel_and_clear() {
    let ws = temp_ws("prompt-queue");
    let mut st = make_state(&ws).await;
    let (tx, rx) = mpsc::channel();
    let abort = Arc::new(AtomicBool::new(false));

    // Submit prompt A (dispatches immediately)
    st.input = "first task".into();
    st.cursor_pos = st.input.len();
    st.handle_key(KeyEvent::from(KeyCode::Enter), &tx, &abort);
    assert!(st.busy);
    assert!(matches!(rx.try_recv().unwrap(), WorkerCmd::Prompt(p) if p == "first task"));

    // Submit B and C while busy -> queued FIFO
    st.input = "second task".into();
    st.cursor_pos = st.input.len();
    st.handle_key(KeyEvent::from(KeyCode::Enter), &tx, &abort);
    st.input = "third task".into();
    st.cursor_pos = st.input.len();
    st.handle_key(KeyEvent::from(KeyCode::Enter), &tx, &abort);
    assert_eq!(st.queued_prompts.len(), 2);
    assert!(
        rx.try_recv().is_err(),
        "queued prompts must not dispatch while busy"
    );

    // Cockpit renders queued badge
    let mut term = Terminal::new(TestBackend::new(110, 30)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert!(buffer_text(&term).contains("queued: 2"));

    // TurnFinished (not cancelled) -> auto-dispatches B
    st.apply_worker_event(WorkerEvent::TurnFinished {
        ok: true,
        cancelled: false,
        message: String::new(),
        provider: st.provider_label.clone(),
        model: st.model_label.clone(),
        context_window: st.context_window,
        tokens_est: 0,
        mode_label: st.mode_label.clone(),
        route_label: st.route_label.clone(),
    });
    assert!(st.dispatch_queued_if_ready(&tx, &abort));
    assert!(matches!(rx.try_recv().unwrap(), WorkerCmd::Prompt(p) if p == "second task"));
    assert_eq!(st.queued_prompts.len(), 1);

    // /queue clear empties remaining queued prompt
    st.input = "/queue clear".into();
    st.cursor_pos = st.input.len();
    st.handle_key(KeyEvent::from(KeyCode::Enter), &tx, &abort);
    assert!(st.queued_prompts.is_empty());

    // Queue another prompt and cancel via Ctrl+C -> clears queue and sets abort
    st.input = "fourth task".into();
    st.cursor_pos = st.input.len();
    st.handle_key(KeyEvent::from(KeyCode::Enter), &tx, &abort);
    assert_eq!(st.queued_prompts.len(), 1);
    st.handle_key(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        &tx,
        &abort,
    );
    assert!(abort.load(std::sync::atomic::Ordering::SeqCst));
    assert!(st.queued_prompts.is_empty());
    assert!(!st.dispatch_next_queued);

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn modal_mouse_scroll_and_row_click_and_copy_mouse_commands() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    let ws = temp_ws("modal-mouse-copy");
    let mut st = make_state(&ws).await;
    let (tx, rx) = mpsc::channel();
    let abort = Arc::new(AtomicBool::new(false));
    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();

    // Seed enough sessions to verify modal scroll & click
    st.available_sessions = (0..6)
        .map(|i| champ_cli_rs::tui::state::SessionRow {
            id: format!("s-{i}"),
            label: format!("Session {i}"),
            created_at: None,
            last_activity_at: 0,
            model: None,
            messages: i + 1,
            checkpoints: 0,
            preview: None,
            stale: false,
            path: ws
                .join(".champ")
                .join("sessions")
                .join(format!("s-{i}.jsonl")),
        })
        .collect();
    st.modal = OverlayModal::Sessions { cursor: 0 };
    term.draw(|f| draw_ui(f, &mut st)).unwrap();

    // Mouse wheel down advances cursor inside Sessions modal instead of scrolling transcript
    let before_transcript_scroll = st.scroll_from_bottom;
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 50,
            row: 15,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    assert_eq!(st.scroll_from_bottom, before_transcript_scroll);
    assert_eq!(st.modal, OverlayModal::Sessions { cursor: 1 });

    // Clicking a rendered modal row selects it
    let (row_rect, row_idx) = st.click_regions.modal_list_rows[2];
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: row_rect.x + 1,
            row: row_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: row_rect.x + 1,
            row: row_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    assert_eq!(st.modal, OverlayModal::None);
    assert!(matches!(
        rx.try_recv().unwrap(),
        WorkerCmd::ResumeSession { id, path }
            if id == format!("s-{row_idx}")
                && path == ws
                    .join(".champ")
                    .join("sessions")
                    .join(format!("s-{row_idx}.jsonl"))
    ));

    // Clicking a recorded tool card toggles expanded_tool
    st.tool_records
        .push(champ_cli_rs::tui::tool_cards::ToolRecord {
            id: 1,
            name: "read_file".into(),
            args_summary: "src/main.rs".into(),
            target: Some("src/main.rs".into()),
            family: champ_cli_rs::tui::tool_cards::ToolFamily::File,
            status: champ_cli_rs::tui::tool_cards::ToolCardStatus::Succeeded,
            started: std::time::Instant::now(),
            duration: Some(std::time::Duration::from_millis(5)),
            output_tail: "fn main() {}".into(),
        });
    st.click_regions
        .tool_card_rows
        .push((ratatui::layout::Rect::new(2, 5, 40, 1), 0));
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 5,
            row: 5,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: 5,
            row: 5,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    assert_eq!(st.expanded_tool, Some(0));

    // /mouse off and /mouse on toggle mouse_capture_enabled
    st.submit_text("/mouse off", &tx, &abort);
    assert!(!st.mouse_capture_enabled);
    st.submit_text("/mouse on", &tx, &abort);
    assert!(st.mouse_capture_enabled);

    // Alt+M toggles mouse_capture_enabled
    st.handle_key(
        KeyEvent::new(KeyCode::Char('m'), KeyModifiers::ALT),
        &tx,
        &abort,
    );
    assert!(!st.mouse_capture_enabled);

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn grouped_model_picker_health_badges_blinking_cursor_hover_and_drag_select() {
    use champ_cli_rs::tui::state::{
        EndpointHealthStatus, OnboardModelRow, OnboardingStep, TuiState, WorkerEvent,
    };
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    let ws = temp_ws("tui-ux-4items");
    let mut st = make_state(&ws).await;
    let (tx, _rx) = mpsc::channel();
    let abort = Arc::new(AtomicBool::new(false));
    let mut term = Terminal::new(TestBackend::new(110, 28)).unwrap();

    // 1. Blinking cursor in Onboarding::EnterUrl
    st.modal = OverlayModal::Onboarding(TuiState::fresh_onboarding_state());
    st.tick = 0; // caret visible
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let ob_buf = buffer_text(&term);
    assert!(
        ob_buf.contains("▏"),
        "expected blinking caret in Onboarding URL input: {ob_buf}"
    );

    // 2. Mouse hover & drag-to-copy in Onboarding::SelectModel ("Add Models")
    let mut ob_state = TuiState::fresh_onboarding_state();
    ob_state.step = OnboardingStep::SelectModel {
        url: "http://localhost:11434".into(),
        protocol: "ollama".into(),
        endpoint_name: "Local Ollama (localhost:11434)".into(),
        models: vec![
            OnboardModelRow {
                id: "auto".into(),
                is_auto: true,
                caps: vec!["chat".into(), "tools".into()],
                embed_only: false,
            },
            OnboardModelRow {
                id: "qwen2.5-coder:32b".into(),
                is_auto: false,
                caps: vec!["chat".into(), "tools".into()],
                embed_only: false,
            },
        ],
        classified_models: vec![],
        cursor: 0,
    };
    st.modal = OverlayModal::Onboarding(ob_state);
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert_eq!(st.click_regions.modal_list_rows.len(), 2);

    // Hover over row 1 moves cursor to 1
    let (row1_rect, row1_idx) = st.click_regions.modal_list_rows[1];
    assert_eq!(row1_idx, 1);
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: row1_rect.x + 2,
            row: row1_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    match &st.modal {
        OverlayModal::Onboarding(ob) => match &ob.step {
            OnboardingStep::SelectModel { cursor, .. } => assert_eq!(*cursor, 1),
            other => panic!("unexpected step: {other:?}"),
        },
        other => panic!("unexpected modal: {other:?}"),
    }

    // Drag across text in row 1 selects & copies without closing the modal
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: row1_rect.x + 2,
            row: row1_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: row1_rect.x + 18,
            row: row1_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: row1_rect.x + 18,
            row: row1_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    assert!(
        matches!(st.modal, OverlayModal::Onboarding(_)),
        "drag-select must not close modal"
    );
    assert!(
        st.copy_toast.is_some(),
        "expected copy toast after drag-select"
    );
    let sel = st
        .text_selection
        .expect("selection should remain highlighted after mouse release");
    assert!(!sel.dragging, "dragging should be false after mouse release");
    assert_eq!(sel.start, (row1_rect.x + 2, row1_rect.y));
    assert_eq!(sel.end, (row1_rect.x + 18, row1_rect.y));

    // Plain left-click clears the retained selection
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: row1_rect.x + 2,
            row: row1_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: row1_rect.x + 2,
            row: row1_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    assert!(
        st.text_selection.is_none(),
        "plain click should clear retained selection"
    );

    // Fast drag (Down + Up without intermediate Drag event) still selects and keeps highlight
    st.copy_toast = None;
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: row1_rect.x + 2,
            row: row1_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: row1_rect.x + 18,
            row: row1_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    let fast_sel = st
        .text_selection
        .expect("fast drag should retain selection after release");
    assert!(!fast_sel.dragging);
    assert_eq!(fast_sel.start, (row1_rect.x + 2, row1_rect.y));
    assert_eq!(fast_sel.end, (row1_rect.x + 18, row1_rect.y));
    assert!(
        st.copy_toast.is_some(),
        "expected copy toast after fast drag"
    );

    // 3 & 4. Option A grouped ModelPicker + live endpoint health badges + hide raw endpoint_id
    st.model_infos = vec![
        ModelChoiceInfo {
            display: "ollama · qwen2.5-coder:32b".into(),
            provider: "ollama".into(),
            model: "qwen2.5-coder:32b".into(),
            detail_id: "ep_deadbeef".into(),
            endpoint_name: "Local Ollama".into(),
            base_url: "http://localhost:11434".into(),
            capabilities: vec!["tools".into()],
        },
        ModelChoiceInfo {
            display: "vllm · llama-3.3-70b".into(),
            provider: "vllm".into(),
            model: "llama-3.3-70b".into(),
            detail_id: "ep_cafebabe".into(),
            endpoint_name: "Work vLLM".into(),
            base_url: "http://10.0.0.5:8000/v1".into(),
            capabilities: vec!["tools".into()],
        },
    ];
    st.apply_worker_event(WorkerEvent::EndpointHealthUpdate {
        endpoint_id: "ep_deadbeef".into(),
        status: EndpointHealthStatus::Online { latency_ms: 18 },
    });
    st.apply_worker_event(WorkerEvent::EndpointHealthUpdate {
        endpoint_id: "ep_cafebabe".into(),
        status: EndpointHealthStatus::Offline("connection refused".into()),
    });
    st.modal = OverlayModal::ModelPicker {
        cursor: 0,
        filter: String::new(),
    };
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let grouped_buf = buffer_text(&term);
    assert!(grouped_buf.contains("Local Ollama"), "buf={grouped_buf}");
    assert!(grouped_buf.contains("Online (18ms)"), "buf={grouped_buf}");
    assert!(grouped_buf.contains("Work vLLM"), "buf={grouped_buf}");
    assert!(grouped_buf.contains("Offline"), "buf={grouped_buf}");
    assert!(
        !grouped_buf.contains("ep_deadbeef"),
        "raw endpoint_id should be hidden by default: {grouped_buf}"
    );
    assert!(
        grouped_buf.contains("Manage Endpoints"),
        "buf={grouped_buf}"
    );

    // Tab reveals raw endpoint IDs
    st.handle_key(KeyEvent::from(KeyCode::Tab), &tx, &abort);
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let details_buf = buffer_text(&term);
    assert!(details_buf.contains("ep_deadbeef"), "buf={details_buf}");

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn doctor_expands_tabs_active_health_never_fakes_healthy_and_hf_paths_clean() {
    use champ_cli_rs::tui::render::expand_tabs_for_tui;
    use champ_cli_rs::tui::state::{format_model_display_name, EndpointHealthStatus, WorkerEvent};

    // 1. HuggingFace snapshot path cleanup & leading slash stripping
    assert_eq!(
        format_model_display_name(
            "/Users/dk/.cache/huggingface/hub/models--mlx-community--Qwen2.5-0.5B-Instruct-4bit/snapshots/a5339a4131f135d0"
        ),
        "mlx-community/Qwen2.5-0.5B-Instruct-4bit"
    );
    assert_eq!(format_model_display_name("/custom/model"), "custom/model");

    // 2. Tab expansion removes all \t characters for TUI rendering
    let expanded =
        expand_tabs_for_tui("ok\tyaml\tconfig.yaml parses cleanly\nFAIL\tllm_http\tdown");
    assert!(!expanded.contains('\t'), "expanded={expanded}");
    assert!(expanded.contains("ok    yaml           config.yaml parses cleanly"));

    let ws = temp_ws("tui-doctor-health-fix");
    let mut st = make_state(&ws).await;
    let (tx, rx) = mpsc::channel();
    st.worker_tx = Some(tx.clone());

    // 3. Initial state starts as checking (not falsely Healthy before probe)
    assert_eq!(st.doctor_dot, "checking");

    // 4. Switching to an unprobed endpoint shows Checking, NOT Healthy
    st.apply_worker_event(WorkerEvent::ActiveEndpointChanged {
        endpoint_id: "ep_remote_mlx".into(),
    });
    st.apply_worker_event(WorkerEvent::SlashFinished {
        provider: "openai-compatible".into(),
        model: "/Users/dk/.cache/huggingface/hub/models--mlx-community--Qwen3.5-4B-MLX-4bit/snapshots/abc123".into(),
        context_window: 128_000,
        tokens_est: 50,
        mode_label: "supervised".into(),
        route_label: String::new(),
    });
    assert_eq!(st.doctor_dot, "checking");

    let mut term = Terminal::new(TestBackend::new(110, 26)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let buf = buffer_text(&term);
    assert!(buf.contains("◌ Checking…"), "buf={buf}");
    assert!(
        !buf.contains("● Healthy"),
        "must not show Healthy before probe: {buf}"
    );
    assert!(
        buf.contains("mlx-community/Qwen3.5-4B-MLX-4bit"),
        "composer should show clean HF model name without openai-compatible/ prefix: {buf}"
    );

    // 5. Probe failure flips status to Down; probe success flips to Healthy (ms)
    st.apply_worker_event(WorkerEvent::EndpointHealthUpdate {
        endpoint_id: "ep_remote_mlx".into(),
        status: EndpointHealthStatus::Offline("connection refused".into()),
    });
    assert_eq!(st.doctor_dot, "down");

    st.apply_worker_event(WorkerEvent::EndpointHealthUpdate {
        endpoint_id: "ep_remote_mlx".into(),
        status: EndpointHealthStatus::Online { latency_ms: 22 },
    });
    assert_eq!(st.doctor_dot, "ok");
    assert_eq!(st.health_latency_ms, Some(22));

    // 6. open_doctor_modal dispatches WorkerCmd::RunDoctor and DoctorReport with \t renders cleanly
    st.open_doctor_modal();
    assert!(matches!(rx.try_recv().unwrap(), WorkerCmd::RunDoctor));
    st.apply_worker_event(WorkerEvent::DoctorReport {
        ok: false,
        llm_ok: false,
        latency_ms: None,
        endpoint_id: "ep_remote_mlx".into(),
        report: "Champ Doctor (native)\nok\tyaml\tconfig.yaml parses cleanly\nFAIL\tllm_http\thttp://192.168.1.64:8030 — connection refused".into(),
    });
    assert_eq!(st.doctor_dot, "down");
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let doc_buf = buffer_text(&term);
    assert!(
        !doc_buf.contains('\t'),
        "doctor modal must never emit raw tabs"
    );
    assert!(doc_buf.contains("192.168.1.64:8030"), "buf={doc_buf}");

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn fullscreen_approval_keys_reply_and_clear_pending() {
    let ws = temp_ws("approval-keys");
    let mut st = make_state(&ws).await;
    let (cmd_tx, _cmd_rx) = mpsc::channel();
    let abort = Arc::new(AtomicBool::new(false));

    let (approve_tx, approve_rx) = mpsc::channel();
    st.pending_approval = Some(PendingApprovalState {
        request: ApprovalRequest::new(
            "write_file",
            &serde_json::json!({ "path": "README.md" }),
            "supervised write",
            None,
        ),
        reply: approve_tx,
    });

    st.handle_key(
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
        &cmd_tx,
        &abort,
    );
    assert!(st.pending_approval.is_none());
    assert!(approve_rx.recv().unwrap());

    let (deny_tx, deny_rx) = mpsc::channel();
    st.pending_approval = Some(PendingApprovalState {
        request: ApprovalRequest::new(
            "write_file",
            &serde_json::json!({ "path": "README.md" }),
            "supervised write",
            None,
        ),
        reply: deny_tx,
    });
    st.handle_key(
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
        &cmd_tx,
        &abort,
    );
    assert!(st.pending_approval.is_none());
    assert!(!deny_rx.recv().unwrap());

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn sessions_modal_enter_emits_resume_session() {
    let ws = temp_ws("sessions-enter");
    let mut st = make_state(&ws).await;
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let abort = Arc::new(AtomicBool::new(false));

    let path = ws.join(".champ").join("sessions").join("alpha.jsonl");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"{}\n").unwrap();
    st.available_sessions = vec![SessionRow {
        id: "alpha".into(),
        label: "Alpha".into(),
        created_at: None,
        last_activity_at: 0,
        model: None,
        messages: 3,
        checkpoints: 0,
        preview: None,
        stale: false,
        path: path.clone(),
    }];
    st.modal = OverlayModal::Sessions { cursor: 0 };

    st.handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &cmd_tx,
        &abort,
    );
    assert_eq!(st.modal, OverlayModal::None);
    assert!(matches!(
        cmd_rx.try_recv().unwrap(),
        WorkerCmd::ResumeSession { id, path: p }
            if id == "alpha" && p == path
    ));

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn autocomplete_endpoints_jobs_and_readonly_modal_mouse_integration() {
    use champ_cli_rs::tui::state::{EndpointModalMode, EndpointRow};
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    let ws = temp_ws("mouse-integration-extended");
    let mut st = make_state(&ws).await;
    let (tx, _rx) = mpsc::channel();
    let abort = Arc::new(AtomicBool::new(false));
    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();

    // 1. Autocomplete popup: hover, scroll wheel inside popup, and click-to-complete
    st.input = "/".into();
    st.cursor_pos = 1;
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let ac_popup = st
        .click_regions
        .autocomplete_popup_rect
        .expect("autocomplete popup rect should be recorded");
    assert!(st.click_regions.autocomplete_rows.len() >= 2);
    let (row1_rect, row1_idx) = st.click_regions.autocomplete_rows[1];

    // Hover moves cursor
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: row1_rect.x + 1,
            row: row1_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    assert_eq!(st.autocomplete_cursor, row1_idx);

    // Wheel scroll down inside popup advances cursor without scrolling transcript
    let before_transcript = st.scroll_from_bottom;
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: ac_popup.x + 2,
            row: ac_popup.y + 1,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    assert_eq!(st.scroll_from_bottom, before_transcript);
    assert_eq!(st.autocomplete_cursor, row1_idx + 1);

    // Left-click completes the clicked suggestion
    let expected_cmd = st.active_autocomplete()[row1_idx]
        .split_whitespace()
        .next()
        .unwrap()
        .to_string();
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: row1_rect.x + 1,
            row: row1_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: row1_rect.x + 1,
            row: row1_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    assert_eq!(st.input, format!("{expected_cmd} "));

    // 2. /endpoints left-click opens Edit modal (instead of only moving cursor)
    st.available_endpoints = vec![
        EndpointRow {
            id: "ep-1".into(),
            name: "First".into(),
            provider: "openai".into(),
            base_url: "https://example.invalid/v1".into(),
            enabled: true,
            credential_label: "set".into(),
            model_count: 1,
        },
        EndpointRow {
            id: "ep-2".into(),
            name: "Second".into(),
            provider: "openai".into(),
            base_url: "https://example.invalid/v2".into(),
            enabled: true,
            credential_label: "set".into(),
            model_count: 2,
        },
    ];
    st.modal = OverlayModal::Endpoints(Box::new(EndpointModalMode::List { cursor: 0 }));
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let (ep_rect, _) = st.click_regions.modal_list_rows[1];
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: ep_rect.x + 1,
            row: ep_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: ep_rect.x + 1,
            row: ep_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    assert!(matches!(
        &st.modal,
        OverlayModal::Endpoints(mode) if matches!(mode.as_ref(), EndpointModalMode::Edit { id, .. } if id == "ep-2")
    ));

    // 3. /jobs left-click moves cursor to clicked row (records hitboxes when JobManager has rows)
    st.modal = OverlayModal::Jobs { cursor: 0 };
    st.click_regions.modal_rect = Some(ratatui::layout::Rect::new(10, 5, 70, 16));
    st.click_regions.modal_list_rows = vec![
        (ratatui::layout::Rect::new(11, 6, 68, 1), 0),
        (ratatui::layout::Rect::new(11, 7, 68, 1), 1),
    ];
    let (job_rect, job_idx) = st.click_regions.modal_list_rows[1];
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: job_rect.x + 1,
            row: job_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: job_rect.x + 1,
            row: job_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    assert_eq!(st.modal, OverlayModal::Jobs { cursor: job_idx });

    // 4. Read-only modals capture wheel scroll without bleeding to transcript
    for modal in [
        OverlayModal::Doctor,
        OverlayModal::Details,
        OverlayModal::Plan,
        OverlayModal::Integrations,
        OverlayModal::Audit,
        OverlayModal::Policy,
        OverlayModal::RoutingExplain,
        OverlayModal::KeybindingsHelp,
    ] {
        st.modal = modal;
        st.modal_scroll = 0;
        let before = st.scroll_from_bottom;
        st.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: 50,
                row: 15,
                modifiers: KeyModifiers::NONE,
            },
            &tx,
            &abort,
        );
        assert_eq!(st.scroll_from_bottom, before);
        assert!(st.modal_scroll > 0);
    }

    // 5. Keybindings overlay opened via show_keybindings dismisses on outside click
    st.modal = OverlayModal::None;
    st.show_keybindings = true;
    st.modal_scroll = 3;
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert!(st.click_regions.modal_rect.is_some());
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    assert!(!st.show_keybindings);
    assert_eq!(st.modal_scroll, 0);

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn long_wrapped_prompt_is_visible_scrollable_and_navigable() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    let ws = temp_ws("long-wrapped-prompt");
    let mut st = make_state(&ws).await;
    let (tx, _rx) = mpsc::channel();
    let abort = Arc::new(AtomicBool::new(false));
    let mut term = Terminal::new(TestBackend::new(60, 24)).unwrap();

    // 1. Single long line (no '\n') wraps across multiple visible rows
    st.input = "START_MARKER ".to_string() + &"a".repeat(130) + " END_MARKER";
    st.cursor_pos = st.input.len();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let rect = st.input_inner_rect.expect("input rect must be set");
    assert!(
        rect.height > 1,
        "wrapped single-line prompt must expand composer height, got {}",
        rect.height
    );
    let buf = buffer_text(&term);
    assert!(buf.contains("START_MARKER"), "start of prompt should be visible");
    assert!(buf.contains("END_MARKER"), "end of prompt should be visible");

    // 2. Very long prompt (> 6 visual rows) scrolls to keep cursor visible and shows indicator
    let very_long = (0..18)
        .map(|i| format!("LINE_{i:02}_CONTENT_FILLER_TEXT"))
        .collect::<Vec<_>>()
        .join(" ");
    st.input = very_long;
    st.cursor_pos = st.input.len();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert!(st.input_scroll > 0, "input should auto-scroll down to cursor");
    let buf_end = buffer_text(&term);
    assert!(
        buf_end.contains("LINE_17_CONTENT"),
        "end of scrolled prompt should be visible"
    );

    // 3. Up arrow navigates through wrapped visual rows (not jumping to history)
    let before_pos = st.cursor_pos;
    st.handle_key(KeyEvent::from(KeyCode::Up), &tx, &abort);
    assert!(
        st.cursor_pos < before_pos,
        "Up arrow should move cursor to previous wrapped visual row"
    );

    // 4. Mouse wheel scroll inside composer scrolls input_scroll instead of transcript
    let before_scroll = st.input_scroll;
    let before_transcript = st.scroll_from_bottom;
    let input_rect = st.input_inner_rect.unwrap();
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: input_rect.x + 3,
            row: input_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    assert_eq!(st.scroll_from_bottom, before_transcript);
    assert!(st.input_scroll < before_scroll);

    // 5. Left-click inside composer moves cursor to the clicked visual row/column
    let click_row = 0usize;
    let click_col = 5usize;
    let expected_pos = {
        let rows = champ_cli_rs::tui::state::wrap_input_rows(&st.input, input_rect.width as usize);
        let row = &rows[st.input_scroll + click_row];
        champ_cli_rs::tui::state::byte_index_at_visual_col(row, &st.input, click_col)
    };
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: input_rect.x + click_col as u16,
            row: input_rect.y + click_row as u16,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: input_rect.x + click_col as u16,
            row: input_rect.y + click_row as u16,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    assert_eq!(st.cursor_pos, expected_pos);

    let _ = std::fs::remove_dir_all(&ws);
}
