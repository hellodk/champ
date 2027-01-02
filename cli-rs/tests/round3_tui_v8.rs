#![cfg(feature = "tui")]

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc};

use champ_cli_rs::agent::jobs::JobManager;
use champ_cli_rs::agent::providers::{detect_capabilities, LlmEndpoint, ProviderKind};
use champ_cli_rs::agent::tools::TodoItem;
use champ_cli_rs::agent::AgentRuntimeContext;
use champ_cli_rs::remote_ssh::{parse_ssh_workspace_spec, SshTransportMetrics};
use champ_cli_rs::tui::cockpit_render::format_terminal_title;
use champ_cli_rs::tui::render::draw_ui;
use champ_cli_rs::tui::state::{
    job_rows, ActiveInspector, OverlayModal, TranscriptKind, TuiState, TuiTheme, WorkerCmd,
    WorkerEvent,
};
use champ_cli_rs::tui::worker::parse_bang_shell_command;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn temp_ws(tag: &str) -> PathBuf {
    let ws = std::env::temp_dir().join(format!("champ-r3-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&ws);
    std::fs::create_dir_all(&ws).unwrap();
    ws
}

fn build_state(ws: &std::path::Path, theme: TuiTheme) -> TuiState {
    let ep = LlmEndpoint {
        id: "ep".into(),
        name: "local".into(),
        kind: ProviderKind::Ollama,
        base_url: "http://127.0.0.1:11434".into(),
        model: "qwen3-coder:30b".into(),
        api_key: None,
        capabilities: detect_capabilities(ProviderKind::Ollama, "qwen3-coder:30b", None),
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let ctx = rt.block_on(AgentRuntimeContext::new(ws, ep, false, false));
    let mut st = TuiState::new(ws, &ctx, theme);
    st.modal = OverlayModal::None;
    st
}

fn buffer_text(term: &Terminal<TestBackend>) -> String {
    let buf = term.backend().buffer();
    let mut text = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            text.push_str(buf[(x, y)].symbol());
        }
        text.push('\n');
    }
    text
}

#[test]
fn default_theme_is_light_and_toggleable() {
    assert!(matches!(TuiTheme::from_flag(None), TuiTheme::Light));
    assert!(matches!(
        TuiTheme::from_flag(Some("light")),
        TuiTheme::Light
    ));
    assert!(matches!(TuiTheme::from_flag(Some("dark")), TuiTheme::Dark));
    assert_eq!(TuiTheme::Light.toggle(), TuiTheme::Dark);
    assert_eq!(TuiTheme::Dark.toggle(), TuiTheme::Light);

    let ws = temp_ws("theme-toggle");
    let mut st = build_state(&ws, TuiTheme::Light);
    let (tx, _rx) = mpsc::channel::<WorkerCmd>();
    let abort = Arc::new(AtomicBool::new(false));
    st.handle_key(
        KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
        &tx,
        &abort,
    );
    assert_eq!(st.theme, TuiTheme::Light);
    assert!(matches!(
        st.modal,
        champ_cli_rs::tui::state::OverlayModal::ThemePicker {
            cursor: 0,
            previous: TuiTheme::Light
        }
    ));
    st.handle_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        &tx,
        &abort,
    );
    assert_eq!(st.theme, TuiTheme::Dark);
    st.handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &tx,
        &abort,
    );
    assert_eq!(st.theme, TuiTheme::Dark);
    assert_eq!(st.modal, champ_cli_rs::tui::state::OverlayModal::None);
    st.submit_text("/theme light", &tx, &abort);
    assert_eq!(st.theme, TuiTheme::Light);
    st.submit_text("/theme dark", &tx, &abort);
    assert_eq!(st.theme, TuiTheme::Dark);
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn v8_layout_no_champ_header_two_card_bgs_and_composer_top() {
    let saved_no_color = std::env::var_os("NO_COLOR");
    std::env::remove_var("NO_COLOR");
    let ws = temp_ws("v8-layout");
    let mut st = build_state(&ws, TuiTheme::Light);
    st.git_branch = Some("main".into());
    st.transcript.clear();
    st.push_user_prompt("hello world".into(), None);
    st.push_item(TranscriptKind::Assistant, "response body");

    let mut term = Terminal::new(TestBackend::new(120, 36)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let text = buffer_text(&term);
    let first_line = text.lines().next().unwrap_or("");

    // Row 0 displays the compact header bar (`champ · workspace · branch`),
    // and never the legacy [1]Chat..[5] nav bar or F2 tabs.
    assert!(!text.contains("[1]Chat"));
    assert!(!text.contains("F2 "));
    assert!(first_line.contains("champ"));
    assert!(first_line.contains("main"));
    // Model sits in the bottom composer status bar; mode & index live in the right panel.
    assert!(text.contains("ollama/qwen3-coder:30b"));
    assert!(text.contains("SUPERVISED"));
    assert!(!text.contains("/theme to switch palette"));

    // Transcript cards render cleanly without You:/Champ:/Tool: prefixes
    assert!(text.contains("hello world"));
    assert!(text.contains("response body"));
    assert!(!text.contains("You:"));
    assert!(!text.contains("Champ:"));
    assert!(!text.contains("Tool:"));

    // When the split Context Rail is visible, context usage is shown once in CONTEXT WINDOW.
    assert!(text.contains("CONTEXT WINDOW"));
    assert!(text.contains("SESSION TELEMETRY"));
    assert!(text.contains("ACTIVE SEMANTIC COLORS"));
    assert!(!text.contains("ctx "));

    // Verify user and assistant card backgrounds on their content rows
    let buf = term.backend().buffer();
    let user_row = (0..36)
        .find(|&y| {
            (0..120)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
                .contains("hello world")
        })
        .expect("user card row");
    let asst_row = (0..36)
        .find(|&y| {
            (0..120)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
                .contains("response body")
        })
        .expect("assistant card row");
    assert_eq!(buf[(3, user_row)].bg, TuiTheme::Light.user_card_bg());
    assert_eq!(buf[(3, asst_row)].bg, TuiTheme::Light.llm_card_bg());

    // When the split rail is hidden, composer status strip surfaces compact `ctx ` usage.
    st.rail_pinned_override = Some(false);
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let hidden_rail_text = buffer_text(&term);
    assert!(hidden_rail_text.contains("ctx "));

    // Terminal title uses package version
    let title = format_terminal_title();
    assert!(title.starts_with("Champ v"));
    assert!(title.contains(&champ_cli_rs::version_string()));

    if let Some(v) = saved_no_color {
        std::env::set_var("NO_COLOR", v);
    } else {
        std::env::remove_var("NO_COLOR");
    }
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn adaptive_cockpit_rail_overlay_attention_and_inspector() {
    let ws = temp_ws("adaptive-cockpit");
    let mut st = build_state(&ws, TuiTheme::Light);
    let (tx, _rx) = mpsc::channel::<WorkerCmd>();
    let abort = Arc::new(AtomicBool::new(false));

    // Wide terminals (>= 100 cols) keep Context Rail visible by default unless hidden with Ctrl+B
    assert!(st.should_show_context_rail(120));
    let mut term = Terminal::new(TestBackend::new(120, 36)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert!(buffer_text(&term).contains("CONTEXT"));

    // Explicit toggle hides the Context Rail at 120x36
    st.toggle_context_rail();
    assert!(!st.should_show_context_rail(120));
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert!(!buffer_text(&term).contains("CONTEXT"));

    // Attention strip appears when attention_reason is set and rail is hidden
    st.attention_reason = Some("Endpoint unreachable".into());
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let att_text = buffer_text(&term);
    assert!(att_text.contains("Attention:"));
    assert!(att_text.contains("[^B Context]"));
    assert!(att_text.contains("[/doctor]"));
    st.attention_reason = None;
    st.rail_pinned_override = None;

    // Adding plan items auto-surfaces Context Rail at >= 100 cols
    st.plan_items.push(TodoItem {
        id: "1".into(),
        content: "Ship Wave 3".into(),
        status: "in_progress".into(),
    });
    assert!(st.should_show_context_rail(120));
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let with_rail = buffer_text(&term);
    assert!(with_rail.contains("CONTEXT"));
    assert!(with_rail.contains("Plan"));
    assert!(with_rail.contains("Diffs"));

    // Clicking a Context Rail inspector row swaps main pane and Esc returns to Chat
    let plan_rect = st
        .click_regions
        .rail_rows
        .iter()
        .find(|(_, insp)| *insp == ActiveInspector::Plan)
        .map(|(r, _)| *r)
        .expect("Plan rail click region");
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: plan_rect.x + 1,
            row: plan_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: plan_rect.x + 1,
            row: plan_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    assert_eq!(st.active_inspector, ActiveInspector::Plan);
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let insp_text = buffer_text(&term);
    assert!(insp_text.contains("Back to Chat"));
    assert!(insp_text.contains("Ship Wave 3"));

    st.handle_key(KeyEvent::from(KeyCode::Esc), &tx, &abort);
    assert_eq!(st.active_inspector, ActiveInspector::Chat);

    // Compact terminal (< 100 cols) hides split rail at rest; ^B opens overlay drawer
    let mut narrow = Terminal::new(TestBackend::new(88, 30)).unwrap();
    assert!(!st.should_show_context_rail(88));
    narrow.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert!(!buffer_text(&narrow).contains("CONTEXT"));

    st.handle_key(
        KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL),
        &tx,
        &abort,
    );
    assert!(st.rail_overlay_open);
    narrow.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert!(buffer_text(&narrow).contains("CONTEXT"));

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn ssh_metrics_auto_enable_context_rail_and_render_telemetry() {
    let target = parse_ssh_workspace_spec("ssh://ops@prod-01:2222/etc/nginx").unwrap();
    let metrics = SshTransportMetrics {
        target,
        openssh_version: "OpenSSH_9.6p1".into(),
        latency_ms: 22,
        remote_branch: Some("master".into()),
        connected: true,
        last_error: None,
    };
    let ws = temp_ws("ssh-rail");
    let mut st = build_state(&ws, TuiTheme::Light);
    st.ssh_info = Some(metrics);
    assert!(st.should_show_context_rail(120));

    let mut term = Terminal::new(TestBackend::new(120, 36)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let text = buffer_text(&term);
    assert!(text.contains("CONTEXT"));
    assert!(text.contains("ops@prod-01"));
    assert!(text.contains("22ms"));
    assert!(text.contains("ssh://ops@prod-01:2222"));

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn failed_user_card_attaches_inline_error_and_retry_shortcut_resubmits() {
    let ws = temp_ws("fail-retry");
    let mut st = build_state(&ws, TuiTheme::Light);
    let (tx, rx) = mpsc::channel::<WorkerCmd>();
    let abort = Arc::new(AtomicBool::new(false));

    st.transcript.clear();
    st.submit_text("ping model", &tx, &abort);
    assert!(matches!(rx.try_recv(), Ok(WorkerCmd::Prompt(ref p)) if p == "ping model"));

    st.apply_worker_event(WorkerEvent::TurnFinished {
        ok: false,
        cancelled: false,
        message: "Connection refused to http://127.0.0.1:8030".into(),
        provider: "ollama".into(),
        model: "qwen3-coder:30b".into(),
        context_window: 32768,
        tokens_est: 10,
        mode_label: "supervised".into(),
        route_label: String::new(),
    });
    assert_eq!(st.last_failed_prompt.as_deref(), Some("ping model"));
    assert!(st.transcript.last().unwrap().inline_error.is_some());

    let mut term = Terminal::new(TestBackend::new(110, 30)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let text = buffer_text(&term);
    assert!(text.contains("[R] Retry"));
    assert!(text.contains("[/model Switch Endpoint]"));
    assert!(text.contains("[/doctor Diagnose]"));

    // Pressing R while input is empty retries last_failed_prompt
    st.handle_key(KeyEvent::from(KeyCode::Char('r')), &tx, &abort);
    assert!(matches!(rx.try_recv(), Ok(WorkerCmd::Prompt(ref p)) if p == "ping model"));

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn shift_tab_and_mouse_click_cycle_permission_mode_and_bang_shell_parity() {
    let ws = temp_ws("mode-cycle");
    let mut st = build_state(&ws, TuiTheme::Light);
    let (tx, rx) = mpsc::channel::<WorkerCmd>();
    let abort = Arc::new(AtomicBool::new(false));

    assert_eq!(st.mode_label, "supervised");
    st.handle_key(KeyEvent::from(KeyCode::BackTab), &tx, &abort);
    assert_eq!(st.mode_label, "read-only");
    assert!(matches!(
        rx.try_recv(),
        Ok(WorkerCmd::SetMode {
            read_only: true,
            auto_approve: false
        })
    ));

    // Render to populate click_regions, then click composer_mode
    let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let mode_rect = st
        .click_regions
        .composer_mode
        .expect("composer_mode click rect");
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: mode_rect.x + 1,
            row: mode_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: mode_rect.x + 1,
            row: mode_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    assert_eq!(st.mode_label, "autonomous");
    assert!(matches!(
        rx.try_recv(),
        Ok(WorkerCmd::SetMode {
            read_only: false,
            auto_approve: true
        })
    ));

    // !ls -ltr and ! ls -ltr parse identically
    assert_eq!(
        parse_bang_shell_command("!ls -ltr"),
        parse_bang_shell_command("! ls -ltr")
    );
    assert_eq!(parse_bang_shell_command("!ls -ltr"), Some(Ok("ls -ltr")));

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn mouse_click_toggles_sandbox_mode() {
    let _env_guard = champ_cli_rs::security::TEST_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    struct ResetOverride;
    impl Drop for ResetOverride {
        fn drop(&mut self) {
            champ_cli_rs::agent::jobs::set_os_isolation_override(None);
        }
    }
    let _reset = ResetOverride;

    let ws = temp_ws("sandbox-click");
    let mut st = build_state(&ws, TuiTheme::Light);
    let (tx, _rx) = mpsc::channel::<WorkerCmd>();
    let abort = Arc::new(AtomicBool::new(false));
    let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();

    // Start from explicit Disabled so the first toggle deterministically switches to Required.
    champ_cli_rs::agent::jobs::set_os_isolation_override(Some(
        champ_cli_rs::agent::jobs::OsIsolationMode::Disabled,
    ));
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let sandbox_rect = st
        .click_regions
        .composer_sandbox
        .expect("composer_sandbox click rect");
    let click = |st: &mut TuiState, rect: ratatui::layout::Rect| {
        st.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: rect.x,
                row: rect.y,
                modifiers: KeyModifiers::NONE,
            },
            &tx,
            &abort,
        );
        st.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                column: rect.x,
                row: rect.y,
                modifiers: KeyModifiers::NONE,
            },
            &tx,
            &abort,
        );
    };

    click(&mut st, sandbox_rect);
    assert_eq!(
        champ_cli_rs::agent::jobs::os_isolation_mode(),
        champ_cli_rs::agent::jobs::OsIsolationMode::Required
    );
    assert!(st.transcript.iter().any(|item| {
        item.text.starts_with("Shell mode set to ") || item.text.starts_with("Shell remains ")
    }));

    // Re-render in case the badge width changed, then click again to disable.
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let sandbox_rect = st
        .click_regions
        .composer_sandbox
        .expect("composer_sandbox click rect after toggle");
    click(&mut st, sandbox_rect);
    assert_eq!(
        champ_cli_rs::agent::jobs::os_isolation_mode(),
        champ_cli_rs::agent::jobs::OsIsolationMode::Disabled
    );

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn clear_conversation_resets_attention_tokens_and_requests_terminal_clear() {
    let ws = temp_ws("clear-reset");
    let mut st = build_state(&ws, TuiTheme::Light);
    st.push_item(TranscriptKind::User, "hello");
    st.tokens_est = 23_628;
    st.attention_reason = Some("LLM HTTP 400 Bad Request: exceed_context_size_error".into());
    st.last_failed_prompt = Some("hello".into());
    st.pending_terminal_clear = false;

    st.clear_conversation();

    assert!(st.transcript.is_empty());
    assert_eq!(st.tokens_est, 0);
    assert_eq!(st.attention_reason, None);
    assert_eq!(st.last_failed_prompt, None);
    assert!(st.pending_terminal_clear);

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn conversation_cleared_preserves_prompt_history_for_up_arrow() {
    let ws = temp_ws("clear-preserves-history");
    let mut st = build_state(&ws, TuiTheme::Light);
    st.prompt_history = vec!["/model".into(), "explain src/main.rs".into()];
    st.history_index = Some(1);
    st.history_draft = "draft".into();
    st.push_item(TranscriptKind::User, "explain src/main.rs");

    st.apply_worker_event(champ_cli_rs::tui::state::WorkerEvent::ConversationCleared);

    assert_eq!(
        st.prompt_history,
        vec!["/model".to_string(), "explain src/main.rs".to_string()]
    );
    assert_eq!(st.history_index, None);
    assert!(st.history_draft.is_empty());

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn sessions_discovery_exposes_created_at_preview_and_prune_stale() {
    let ws = temp_ws("sessions-metadata-prune");
    let sessions_dir = champ_cli_rs::session::sessions_dir(&ws);
    std::fs::create_dir_all(&sessions_dir).unwrap();

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let old_ms = now_ms - (10 * 24 * 60 * 60 * 1000);

    let fresh_path = sessions_dir.join("sess-fresh.jsonl");
    std::fs::write(
        &fresh_path,
        format!(
            "{{\"kind\":\"header\",\"id\":\"sess-fresh\",\"createdAt\":{now_ms},\"model\":\"test-model\"}}\n{{\"kind\":\"messages\",\"at\":{now_ms},\"messages\":[{{\"role\":\"user\",\"content\":\"fix login redirect bug\"}}]}}\n"
        ),
    )
    .unwrap();

    let stale_path = sessions_dir.join("sess-stale.jsonl");
    std::fs::write(
        &stale_path,
        format!(
            "{{\"kind\":\"header\",\"id\":\"sess-stale\",\"createdAt\":{old_ms},\"model\":\"old-model\"}}\n{{\"kind\":\"messages\",\"at\":{old_ms},\"messages\":[{{\"role\":\"user\",\"content\":\"old experiment\"}}]}}\n"
        ),
    )
    .unwrap();

    let discovery = champ_cli_rs::session::discover_sessions_bounded(
        &ws,
        champ_cli_rs::session::TUI_SESSION_DISCOVERY_BUDGET,
    )
    .unwrap();
    assert_eq!(discovery.sessions.len(), 2);
    let fresh = discovery
        .sessions
        .iter()
        .find(|s| s.id == "sess-fresh")
        .unwrap();
    assert_eq!(fresh.created_at, Some(now_ms));
    assert_eq!(fresh.preview.as_deref(), Some("fix login redirect bug"));

    let mut st = build_state(&ws, TuiTheme::Light);
    st.available_sessions = discovery
        .sessions
        .into_iter()
        .map(|s| champ_cli_rs::tui::state::SessionRow {
            stale: champ_cli_rs::session::is_session_stale(
                &s,
                now_ms,
                champ_cli_rs::session::STALE_SESSION_AGE_MS,
            ),
            label: s.id.clone(),
            id: s.id,
            created_at: s.created_at,
            last_activity_at: s.last_activity_at,
            model: s.model,
            messages: s.messages,
            checkpoints: s.checkpoints,
            preview: s.preview,
            path: s.path,
        })
        .collect();
    st.modal = champ_cli_rs::tui::state::OverlayModal::Sessions { cursor: 0 };

    let (cmd_tx, _cmd_rx) = std::sync::mpsc::channel();
    let abort = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    st.handle_key(
        crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char('p'),
            crossterm::event::KeyModifiers::NONE,
        ),
        &cmd_tx,
        &abort,
    );
    assert!(matches!(
        st.modal,
        champ_cli_rs::tui::state::OverlayModal::ConfirmPruneStaleSessions { count: 1, .. }
    ));

    st.handle_key(
        crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Enter,
            crossterm::event::KeyModifiers::NONE,
        ),
        &cmd_tx,
        &abort,
    );
    assert_eq!(st.available_sessions.len(), 1);
    assert_eq!(st.available_sessions[0].id, "sess-fresh");
    assert!(fresh_path.exists());
    assert!(!stale_path.exists());

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn single_muted_wood_bell_triggers_on_turn_done_error_approval_and_question() {
    use champ_cli_rs::tui::bell::BellCue;
    use champ_cli_rs::tui::state::WorkerEvent;

    let ws = temp_ws("bell-everywhere");
    let mut st = build_state(&ws, TuiTheme::Light);

    // Cancelled turn should NOT ring
    st.apply_worker_event(WorkerEvent::TurnFinished {
        ok: false,
        cancelled: true,
        message: "Cancelled".into(),
        provider: "p".into(),
        model: "m".into(),
        context_window: 0,
        tokens_est: 0,
        mode_label: "supervised".into(),
        route_label: String::new(),
    });
    assert_eq!(st.pending_bell, None);

    // Successful turn rings
    st.apply_worker_event(WorkerEvent::TurnFinished {
        ok: true,
        cancelled: false,
        message: "Done".into(),
        provider: "p".into(),
        model: "m".into(),
        context_window: 0,
        tokens_est: 0,
        mode_label: "supervised".into(),
        route_label: String::new(),
    });
    assert_eq!(st.pending_bell.take(), Some(BellCue::MutedWoodError));

    // Failed turn rings
    st.apply_worker_event(WorkerEvent::TurnFinished {
        ok: false,
        cancelled: false,
        message: "boom".into(),
        provider: "p".into(),
        model: "m".into(),
        context_window: 0,
        tokens_est: 0,
        mode_label: "supervised".into(),
        route_label: String::new(),
    });
    assert_eq!(st.pending_bell.take(), Some(BellCue::MutedWoodError));

    // Question prompt rings
    let (tx, _rx) = std::sync::mpsc::channel();
    st.apply_worker_event(WorkerEvent::AskUserRequest {
        question: "Continue?".into(),
        options: vec!["Yes".into(), "No".into()],
        reply: tx,
    });
    assert_eq!(st.pending_bell.take(), Some(BellCue::MutedWoodError));

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn export_transcript_writes_redacted_markdown_and_json_files() {
    let ws = temp_ws("export-session-logs");
    let mut st = build_state(&ws, TuiTheme::Light);
    let secret = format!("ghp_{}", "x".repeat(24));
    st.push_item(TranscriptKind::User, "diagnose build failure");
    st.push_item(TranscriptKind::Assistant, format!("token was {secret}"));

    let md_path = st.export_transcript_to_file(false, None).unwrap();
    let md = std::fs::read_to_string(&md_path).unwrap();
    assert!(md.contains("# Champ Session Log Export"));
    assert!(md.contains("diagnose build failure"));
    assert!(md.contains("[REDACTED]"));
    assert!(!md.contains(&secret));

    let json_path = st
        .export_transcript_to_file(true, Some("out/session.json"))
        .unwrap();
    let raw_json = std::fs::read_to_string(&json_path).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&raw_json).unwrap();
    assert_eq!(doc["items"].as_array().unwrap().len(), st.transcript.len());
    assert!(!raw_json.contains(&secret));

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn truncation_finish_reason_length_does_not_mark_endpoint_down() {
    use champ_cli_rs::tui::state::WorkerEvent;

    let ws = temp_ws("truncation-keeps-healthy-dot");
    let mut st = build_state(&ws, TuiTheme::Light);
    st.doctor_dot = "healthy".into();

    st.apply_worker_event(WorkerEvent::TurnFinished {
        ok: false,
        cancelled: false,
        message: "LLM response truncated before completion (finish_reason: length)".into(),
        provider: "openai-compatible".into(),
        model: "qwen-9b".into(),
        context_window: 32_768,
        tokens_est: 5_827,
        mode_label: "supervised".into(),
        route_label: "coding".into(),
    });
    assert_eq!(st.doctor_dot, "healthy");

    st.apply_worker_event(WorkerEvent::TurnFinished {
        ok: false,
        cancelled: false,
        message: "error sending request for url (http://127.0.0.1:11434/v1/chat/completions)".into(),
        provider: "openai-compatible".into(),
        model: "qwen-9b".into(),
        context_window: 32_768,
        tokens_est: 5_827,
        mode_label: "supervised".into(),
        route_label: "coding".into(),
    });
    assert_eq!(st.doctor_dot, "down");

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn index_status_label_reports_live_when_watch_marker_pid_is_alive() {
    let ws = temp_ws("index-live-indicator");
    assert_eq!(
        champ_cli_rs::tui::state::index_status_label(&ws),
        "none (champ index)"
    );

    let marker = champ_cli_rs::index_cmd::index_watch_marker_path(&ws);
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    std::fs::write(&marker, std::process::id().to_string()).unwrap();
    assert_eq!(
        champ_cli_rs::tui::state::index_status_label(&ws),
        "index: live"
    );

    std::fs::write(&marker, "999999999").unwrap();
    assert_eq!(
        champ_cli_rs::tui::state::index_status_label(&ws),
        "none (champ index)"
    );

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn job_tray_shows_elapsed_no_timeout_and_stuck_attention_strip() {
    let _env_guard = champ_cli_rs::security::TEST_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prev_stuck = std::env::var("CHAMP_JOB_STUCK_WARN_SECS").ok();
    std::env::set_var("CHAMP_JOB_STUCK_WARN_SECS", "0");
    std::env::remove_var("CHAMP_JOB_WALL_CLOCK_TIMEOUT_SECS");
    let ws = temp_ws("job-tray-honest").canonicalize().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        JobManager::global().start(&ws, "sleep 600").await.unwrap();
    });
    let mut st = build_state(&ws, TuiTheme::Light);
    assert_eq!(st.active_job_count(), 1);
    let rows = job_rows(&ws);
    assert!(
        rows.iter()
            .any(|r| r.contains("no timeout configured") && r.contains("elapsed=")),
        "job_rows: {rows:?}"
    );
    st.refresh_background_job_attention();
    assert!(st
        .attention_reason
        .as_ref()
        .is_some_and(|r| r.contains("Background jobs:")));
    let mut term = Terminal::new(TestBackend::new(88, 40)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let text = buffer_text(&term);
    assert!(text.contains("Background jobs"));
    assert!(text.contains("Attention:"));
    JobManager::global().kill_workspace(&ws);
    if let Some(v) = prev_stuck {
        std::env::set_var("CHAMP_JOB_STUCK_WARN_SECS", v);
    } else {
        std::env::remove_var("CHAMP_JOB_STUCK_WARN_SECS");
    }
    let _ = std::fs::remove_dir_all(&ws);
}
