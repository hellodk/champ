#![cfg(feature = "tui")]

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc};

use champ_cli_rs::agent::llm::LlmEndpoint;
use champ_cli_rs::agent::providers::{detect_capabilities, ProviderKind};
use champ_cli_rs::agent::tool_preview::{ApprovalRequest, ToolPreview};
use champ_cli_rs::agent::AgentRuntimeContext;
use champ_cli_rs::policy_cmd::{
    allow_shell_prefix_for_session_rule, evaluate_tool_call, PolicyLayers,
};
use champ_cli_rs::tui::approval_ui::{approval_shell_prefix_rule, is_high_risk_approval};
use champ_cli_rs::tui::events::compose_in_external_editor_with;
use champ_cli_rs::tui::render::draw_ui;
use champ_cli_rs::tui::state::{
    ActiveInspector, OverlayModal, PendingApprovalState, TranscriptKind, TuiState, TuiTheme,
    WorkerCmd, WorkerEvent,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::backend::TestBackend;
use ratatui::style::Color;
use ratatui::Terminal;
use serde_json::json;

fn temp_ws(name: &str) -> PathBuf {
    let ws = std::env::temp_dir().join(format!("champ-p2-tui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&ws);
    std::fs::create_dir_all(&ws).unwrap();
    ws
}

async fn make_state(ws: &std::path::Path, theme: TuiTheme) -> TuiState {
    let ep = LlmEndpoint {
        id: "ep-main".into(),
        name: "Anthropic".into(),
        kind: ProviderKind::Anthropic,
        base_url: "https://api.anthropic.com".into(),
        model: "claude-sonnet-4".into(),
        api_key: None,
        capabilities: detect_capabilities(ProviderKind::Anthropic, "claude-sonnet-4", None),
    };
    let ctx = AgentRuntimeContext::new(ws, ep, false, false).await;
    let mut st = TuiState::new(ws, &ctx, theme);
    st.modal = OverlayModal::None;
    st.transcript.clear();
    st
}

fn buffer_text(term: &Terminal<TestBackend>) -> String {
    let buf = term.backend().buffer();
    let area = buf.area;
    let mut out = String::new();
    for y in 0..area.height {
        let mut row = String::new();
        for x in 0..area.width {
            row.push_str(buf[(x, y)].symbol());
        }
        out.push_str(row.trim_end());
        out.push('\n');
    }
    out
}

#[tokio::test]
async fn streaming_markdown_fences_tables_lists_and_no_color_snapshot() {
    let _guard = champ_cli_rs::security::TEST_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let saved_no_color = std::env::var_os("NO_COLOR");
    std::env::remove_var("NO_COLOR");

    let ws = temp_ws("streaming-md");
    let mut st = make_state(&ws, TuiTheme::Dark).await;
    st.rail_pinned_override = Some(false);
    st.busy = true;
    // Unclosed in-progress streaming Rust fence + heading, list, quote, table, inline styles
    let streaming_md = [
        "## Live Summary",
        "- First *italic* and **bold** item with [docs](https://example.com)",
        "1. Ordered step",
        "> Blockquote note",
        "| ColA | ColB |",
        "| --- | --- |",
        "| alpha | beta |",
        "```rust",
        "pub fn greet() -> usize { let msg = \"hello\"; 42 }",
    ]
    .join("\n");
    st.streaming_buf = streaming_md.clone();

    let mut term = Terminal::new(TestBackend::new(110, 32)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let live_text = buffer_text(&term);
    assert!(live_text.contains("## Live Summary"), "live:\n{live_text}");
    assert!(live_text.contains("• First"), "live:\n{live_text}");
    assert!(live_text.contains("1. Ordered step"), "live:\n{live_text}");
    assert!(live_text.contains("│ Blockquote note"), "live:\n{live_text}");
    assert!(live_text.contains("ColA"), "live:\n{live_text}");
    assert!(live_text.contains("─┼─"), "live:\n{live_text}");
    assert!(live_text.contains("╭─ rust"), "unclosed fence header missing:\n{live_text}");
    assert!(live_text.contains("pub fn greet()"), "live:\n{live_text}");

    // Verify syntax highlighting colors are actually present in the rendered buffer
    let has_colored_cell = term
        .backend()
        .buffer()
        .content
        .iter()
        .any(|c| c.fg != Color::Reset && c.bg != Color::Reset);
    assert!(has_colored_cell, "expected styled cells when NO_COLOR is unset");

    // Finalize turn with closing fence and verify consistent rendering (no structural reflow)
    st.streaming_buf.push_str("\n```");
    st.apply_worker_event(WorkerEvent::TurnFinished {
        ok: true,
        cancelled: false,
        message: String::new(),
        provider: "anthropic".into(),
        model: "claude-sonnet-4".into(),
        context_window: 200_000,
        tokens_est: 120,
        mode_label: "supervised".into(),
        route_label: String::new(),
    });
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let final_text = buffer_text(&term);
    assert!(final_text.contains("╭─ rust"), "final:\n{final_text}");
    assert!(final_text.contains("╰─"), "closing fence missing:\n{final_text}");
    assert!(final_text.contains("pub fn greet()"), "final:\n{final_text}");
    assert!(final_text.contains("─┼─"), "table missing after finish:\n{final_text}");

    // Now enable NO_COLOR and assert all rendered cells are unstyled Reset/Reset
    std::env::set_var("NO_COLOR", "1");
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let no_color_text = buffer_text(&term);
    assert!(no_color_text.contains("pub fn greet()"));
    assert!(
        term.backend()
            .buffer()
            .content
            .iter()
            .all(|c| c.fg == Color::Reset && c.bg == Color::Reset),
        "NO_COLOR must strip all fg/bg colors from rendered buffer"
    );

    if let Some(v) = saved_no_color {
        std::env::set_var("NO_COLOR", v);
    } else {
        std::env::remove_var("NO_COLOR");
    }
    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn diffs_inspector_uses_diff_view_component_and_error_card_renders_in_cockpit() {
    let ws = temp_ws("diffs-and-errors");
    let mut st = make_state(&ws, TuiTheme::MidnightIndigo).await;
    let (tx, _rx) = mpsc::channel::<WorkerCmd>();
    let abort = Arc::new(AtomicBool::new(false));

    st.record_file_diff(
        "src/lib.rs",
        "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,3 +1,3 @@\n fn a() {\n-    old_call();\n+    new_call();\n }",
    );
    st.record_file_diff(
        "src/util.rs",
        "--- a/src/util.rs\n+++ b/src/util.rs\n@@ -1,2 +1,2 @@\n-const X: i32 = 1;\n+const X: i32 = 2;",
    );
    st.active_inspector = ActiveInspector::Diffs;

    let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let unified = buffer_text(&term);
    assert!(unified.contains("src/lib.rs"), "unified:\n{unified}");
    assert!(unified.contains("(unified)"), "unified:\n{unified}");
    assert!(unified.contains("-    old_call();"), "unified:\n{unified}");
    assert!(unified.contains("+    new_call();"), "unified:\n{unified}");
    assert!(unified.contains("Changed (2)"), "unified:\n{unified}");

    // Toggle side-by-side mode with 's'
    st.handle_key(KeyEvent::from(KeyCode::Char('s')), &tx, &abort);
    assert!(st.diff_inspector_side_by_side);
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let sbs = buffer_text(&term);
    assert!(sbs.contains("(side-by-side)"), "sbs:\n{sbs}");
    assert!(sbs.contains(" │ "), "sbs:\n{sbs}");

    // Switch to second changed file with ']'
    st.handle_key(KeyEvent::from(KeyCode::Char(']')), &tx, &abort);
    assert_eq!(st.diff_inspector_selected, 1);
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let second = buffer_text(&term);
    assert!(second.contains("src/util.rs"), "second:\n{second}");
    assert!(second.contains("+const X: i32 = 2;"), "second:\n{second}");

    // Return to Chat and verify ErrorCardModel renders structured auth error card
    st.handle_key(KeyEvent::from(KeyCode::Esc), &tx, &abort);
    assert_eq!(st.active_inspector, ActiveInspector::Chat);
    st.push_item(TranscriptKind::Error, "Anthropic HTTP 401 unauthorized: invalid api key");
    st.apply_worker_event(WorkerEvent::TurnFinished {
        ok: false,
        cancelled: false,
        message: "Anthropic HTTP 401 unauthorized: invalid api key".into(),
        provider: "anthropic".into(),
        model: "claude-sonnet-4".into(),
        context_window: 200_000,
        tokens_est: 50,
        mode_label: "supervised".into(),
        route_label: String::new(),
    });
    assert!(st.active_error_card.is_some());
    assert!(st
        .active_error_card
        .as_ref()
        .unwrap()
        .title
        .contains("Authentication failed"));

    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let err_view = buffer_text(&term);
    assert!(
        err_view.contains("Authentication failed"),
        "expected ErrorCardModel title in cockpit:\n{err_view}"
    );
    assert!(
        err_view.contains("/endpoints"),
        "expected ErrorCardModel recovery command in cockpit:\n{err_view}"
    );

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn scrollable_approval_modal_high_risk_enter_guard_and_shell_prefix_rule() {
    let ws = temp_ws("approval-scroll-risk");
    let mut st = make_state(&ws, TuiTheme::Dark).await;
    let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCmd>();
    let abort = Arc::new(AtomicBool::new(false));

    // 1. Long 60-line diff preview is scrollable past 36 lines with pinned hint footer
    let long_diff = (1..=60)
        .map(|i| format!("+added_line_{i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    let pv = ToolPreview::diff(long_diff, "write big.rs", vec!["big.rs".into()]);
    let (reply_tx, reply_rx) = mpsc::channel();
    st.pending_approval = Some(PendingApprovalState {
        request: ApprovalRequest::new("write_file", &json!({"path": "big.rs"}), "supervised", Some(pv)),
        reply: reply_tx,
    });

    let mut term = Terminal::new(TestBackend::new(110, 24)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let top_view = buffer_text(&term);
    assert!(top_view.contains("+added_line_01"), "top:\n{top_view}");
    assert!(top_view.contains("↑/↓ scroll"), "missing scroll indicator:\n{top_view}");
    assert!(top_view.contains("[y] allow once"), "missing pinned hint:\n{top_view}");
    assert!(!top_view.contains("+added_line_58"), "line 58 should be below viewport initially");

    // Scroll down with PageDown/j until line 58 is visible
    for _ in 0..6 {
        st.handle_key(KeyEvent::from(KeyCode::PageDown), &cmd_tx, &abort);
    }
    assert!(st.approval_scroll > 0);
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let bottom_view = buffer_text(&term);
    assert!(bottom_view.contains("+added_line_58"), "scrolled:\n{bottom_view}");
    assert!(bottom_view.contains("[y] allow once"), "hint must remain pinned:\n{bottom_view}");

    // Scroll back up with Home
    st.handle_key(KeyEvent::from(KeyCode::Home), &cmd_tx, &abort);
    assert_eq!(st.approval_scroll, 0);
    st.handle_key(KeyEvent::from(KeyCode::Char('n')), &cmd_tx, &abort);
    assert!(!reply_rx.recv().unwrap());

    // 2. High-risk shell command: bare Enter MUST NOT auto-approve; explicit 'y' approves
    let risky_pv = ToolPreview::command("rm -rf /tmp/old_build", Some("/tmp".into()), "shell");
    let risky_req = ApprovalRequest::new(
        "run_terminal_cmd",
        &json!({"command": "rm -rf /tmp/old_build"}),
        "supervised shell",
        Some(risky_pv),
    );
    assert!(is_high_risk_approval(&risky_req));
    assert!(approval_shell_prefix_rule(&risky_req).is_none());

    let (risk_tx, risk_rx) = mpsc::channel();
    st.pending_approval = Some(PendingApprovalState {
        request: risky_req,
        reply: risk_tx,
    });
    st.handle_key(KeyEvent::from(KeyCode::Enter), &cmd_tx, &abort);
    assert!(
        st.pending_approval.is_some(),
        "bare Enter must NOT approve high-risk shell commands"
    );
    assert!(risk_rx.try_recv().is_err());

    // Session cache 'a' must also be rejected for high-risk commands
    st.handle_key(KeyEvent::from(KeyCode::Char('a')), &cmd_tx, &abort);
    assert!(st.pending_approval.is_some());
    assert!(risk_rx.try_recv().is_err());

    // Explicit 'y' approves high-risk command once
    st.handle_key(KeyEvent::from(KeyCode::Char('y')), &cmd_tx, &abort);
    assert!(st.pending_approval.is_none());
    assert!(risk_rx.recv().unwrap());

    // 3. Safe shell command: 'p' creates session shell-prefix allow rule end-to-end
    let safe_pv = ToolPreview::command("cargo test --lib", Some("/ws".into()), "shell");
    let safe_req = ApprovalRequest::new(
        "run_terminal_cmd",
        &json!({"command": "cargo test --lib"}),
        "supervised shell",
        Some(safe_pv),
    );
    assert!(!is_high_risk_approval(&safe_req));
    let rule = approval_shell_prefix_rule(&safe_req).expect("expected safe prefix rule");
    assert_eq!(rule.target, "cargo test *");

    let (p_tx, p_rx) = mpsc::channel();
    st.pending_approval = Some(PendingApprovalState {
        request: safe_req,
        reply: p_tx,
    });
    st.handle_key(KeyEvent::from(KeyCode::Char('p')), &cmd_tx, &abort);
    assert!(st.pending_approval.is_none());
    assert!(p_rx.recv().unwrap());
    assert!(st
        .session_allowed_shell_prefixes
        .contains(&"cargo test *".to_string()));
    assert!(matches!(
        cmd_rx.try_recv(),
        Ok(WorkerCmd::Slash(ref s)) if s == "/allow-shell-prefix cargo test --lib"
    ));

    // Subsequent matching shell command is auto-approved in TUI state without modal
    let (auto_tx, auto_rx) = mpsc::channel();
    let next_req = ApprovalRequest::new(
        "run_terminal_cmd",
        &json!({"command": "cargo test --tests"}),
        "supervised shell",
        Some(ToolPreview::command("cargo test --tests", None, "shell")),
    );
    st.apply_worker_event(WorkerEvent::ApprovalRequest {
        request: next_req,
        reply: auto_tx,
    });
    assert!(st.pending_approval.is_none());
    assert!(auto_rx.recv().unwrap());

    // Policy engine end-to-end: allow_shell_prefix_for_session_rule satisfies default ASK
    let base_layers = PolicyLayers::default();
    let rule = allow_shell_prefix_for_session_rule("cargo test --lib").unwrap();
    let with_session = base_layers.with_session_rules(&[rule]);
    let ev_match = evaluate_tool_call(
        &with_session,
        "run_terminal_cmd",
        &json!({"command": "cargo test --all"}),
        true,
        false,
    );
    assert_eq!(ev_match.decision, "ALLOW");
    assert_eq!(ev_match.source, "session");
    let ev_exact = evaluate_tool_call(
        &with_session,
        "run_terminal_cmd",
        &json!({"command": "cargo test"}),
        true,
        false,
    );
    assert_eq!(ev_exact.decision, "ALLOW");
    let ev_other = evaluate_tool_call(
        &with_session,
        "run_terminal_cmd",
        &json!({"command": "git status"}),
        true,
        false,
    );
    assert_eq!(ev_other.decision, "ASK");

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn composer_grapheme_safety_word_nav_deletion_undo_redo_editor_and_image_paste() {
    let ws = temp_ws("composer-p2");
    let mut st = make_state(&ws, TuiTheme::Light).await;
    let (tx, _rx) = mpsc::channel::<WorkerCmd>();
    let abort = Arc::new(AtomicBool::new(false));

    // 1. Grapheme-safe backspace/delete/navigation on ZWJ emoji and combining mark
    st.input = "a👨‍👩‍👧‍👦e\u{0301}z".into();
    st.cursor_pos = st.input.len();
    st.handle_key(KeyEvent::from(KeyCode::Left), &tx, &abort); // before 'z'
    st.handle_key(KeyEvent::from(KeyCode::Backspace), &tx, &abort); // deletes entire e + \u{0301}
    assert_eq!(st.input, "a👨‍👩‍👧‍👦z");
    st.handle_key(KeyEvent::from(KeyCode::Backspace), &tx, &abort); // deletes entire ZWJ family emoji
    assert_eq!(st.input, "az");
    st.handle_key(KeyEvent::from(KeyCode::Delete), &tx, &abort); // deletes 'z'
    assert_eq!(st.input, "a");

    // 2. Undo / Redo (Ctrl+Z, Ctrl+Y, Alt+Shift+Z)
    st.handle_key(
        KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL),
        &tx,
        &abort,
    );
    assert_eq!(st.input, "az");
    st.handle_key(
        KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL),
        &tx,
        &abort,
    );
    assert_eq!(st.input, "a👨‍👩‍👧‍👦z");
    st.handle_key(
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
        &tx,
        &abort,
    );
    assert_eq!(st.input, "az");
    st.handle_key(
        KeyEvent::new(KeyCode::Char('Z'), KeyModifiers::ALT | KeyModifiers::SHIFT),
        &tx,
        &abort,
    );
    assert_eq!(st.input, "a");

    // 3. Word navigation (Ctrl+Left/Right, Alt+B/F) and deletion (Ctrl+W, Ctrl+U, Ctrl+K)
    st.input = "alpha beta gamma delta".into();
    st.cursor_pos = st.input.len();
    st.handle_key(
        KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL),
        &tx,
        &abort,
    );
    assert_eq!(&st.input[st.cursor_pos..], "delta");
    st.handle_key(
        KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT),
        &tx,
        &abort,
    );
    assert_eq!(&st.input[st.cursor_pos..], "gamma delta");
    st.handle_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::CONTROL),
        &tx,
        &abort,
    );
    assert_eq!(&st.input[st.cursor_pos..], " delta");
    st.handle_key(
        KeyEvent::new(KeyCode::Char('f'), KeyModifiers::ALT),
        &tx,
        &abort,
    );
    assert_eq!(st.cursor_pos, st.input.len());

    // Ctrl+W deletes previous word ("delta")
    st.handle_key(
        KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL),
        &tx,
        &abort,
    );
    assert_eq!(st.input, "alpha beta gamma ");

    // Ctrl+U deletes from start of line to cursor
    st.cursor_pos = "alpha ".len();
    st.handle_key(
        KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
        &tx,
        &abort,
    );
    assert_eq!(st.input, "beta gamma ");
    assert_eq!(st.cursor_pos, 0);

    // Ctrl+K deletes from cursor to end of line
    st.cursor_pos = "beta".len();
    st.handle_key(
        KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL),
        &tx,
        &abort,
    );
    assert_eq!(st.input, "beta");

    // 4. External editor shortcuts (Ctrl+G and Ctrl+X Ctrl+E) + helper test
    assert!(!st.pending_external_editor);
    st.handle_key(
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
        &tx,
        &abort,
    );
    assert!(st.pending_external_editor);
    st.pending_external_editor = false;

    st.handle_key(
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL),
        &tx,
        &abort,
    );
    st.handle_key(
        KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL),
        &tx,
        &abort,
    );
    assert!(st.pending_external_editor);

    #[cfg(unix)]
    {
        let script = ws.join("fake_editor.sh");
        std::fs::write(&script, "#!/bin/sh\necho 'edited prompt' > \"$1\"\n").unwrap();
        let out = compose_in_external_editor_with("initial", Some(&format!("sh {}", script.display())))
            .unwrap();
        assert_eq!(out.trim(), "edited prompt");
    }

    // 5. Image path paste attaches @<rel_path> and raises toast
    let img_path = ws.join("screenshot.png");
    std::fs::write(
        &img_path,
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0],
    )
    .unwrap();
    st.input.clear();
    st.cursor_pos = 0;
    st.handle_paste(&img_path.display().to_string());
    assert_eq!(st.input, "@screenshot.png ");
    assert!(st
        .toasts
        .active()
        .is_some_and(|t| t.message.contains("screenshot.png")));

    let _ = std::fs::remove_dir_all(&ws);
}
