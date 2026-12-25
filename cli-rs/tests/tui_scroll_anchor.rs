#![cfg(feature = "tui")]

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc};

use champ_cli_rs::agent::llm::LlmEndpoint;
use champ_cli_rs::agent::providers::{detect_capabilities, ProviderKind};
use champ_cli_rs::agent::AgentRuntimeContext;
use champ_cli_rs::tui::render::draw_ui;
use champ_cli_rs::tui::state::{
    OverlayModal, TranscriptKind, TuiState, TuiTheme, WorkerCmd, WorkerEvent,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn temp_ws(name: &str) -> PathBuf {
    let ws =
        std::env::temp_dir().join(format!("champ-scroll-anchor-{name}-{}", std::process::id()));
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
    st.transcript.clear();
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

fn top_rows_text(term: &Terminal<TestBackend>, n: usize) -> String {
    buffer_text(term)
        .lines()
        .take(n)
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn state_scrolled_up_preserves_anchor_and_counts_unseen_on_appends() {
    let ws = temp_ws("state-scrolled-up");
    let mut st = make_state(&ws).await;

    for i in 0..20 {
        st.push_item(TranscriptKind::Assistant, format!("entry-{i:02}"));
    }
    assert!(st.is_following_bottom());
    assert_eq!(st.unseen_new_items, 0);

    // Scroll up before any render
    st.scroll_up(10);
    assert!(!st.is_following_bottom());
    assert!(st.scroll_from_bottom > 0);
    let pinned_anchor = st.scroll_anchor.expect("scroll anchor should be captured");

    // Append tool, system, error, and assistant items
    st.apply_worker_event(WorkerEvent::ToolStart {
        id: "call-1".into(),
        name: "read_file".into(),
        summary: r#"{"path":"src/main.rs"}"#.into(),
        path: Some("src/main.rs".into()),
    });
    st.push_item(TranscriptKind::System, "system notice");
    st.push_item(TranscriptKind::Error, "error notice");
    st.push_item(TranscriptKind::Assistant, "assistant reply");

    assert_eq!(
        st.scroll_anchor,
        Some(pinned_anchor),
        "logical viewport anchor must remain unchanged when scrolled up"
    );
    assert!(!st.is_following_bottom());
    assert_eq!(st.unseen_new_items, 4);

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn state_at_bottom_keeps_auto_follow_enabled_on_tool_and_stream_events() {
    let ws = temp_ws("state-at-bottom");
    let mut st = make_state(&ws).await;

    for i in 0..10 {
        st.push_item(TranscriptKind::Assistant, format!("msg-{i:02}"));
    }
    assert!(st.is_following_bottom());
    assert_eq!(st.scroll_anchor, None);

    st.apply_worker_event(WorkerEvent::Delta("streaming chunk ".into()));
    st.apply_worker_event(WorkerEvent::ToolStart {
        id: "call-1".into(),
        name: "grep_search".into(),
        summary: r#"{"query":"scroll_from_bottom"}"#.into(),
        path: None,
    });
    st.apply_worker_event(WorkerEvent::ToolResult {
        id: "call-1".into(),
        name: "grep_search".into(),
        ok: true,
        summary: "found 3 matches".into(),
    });
    st.push_item(TranscriptKind::System, "done");
    st.push_item(TranscriptKind::Error, "warn");

    assert!(st.is_following_bottom());
    assert_eq!(st.scroll_from_bottom, 0);
    assert_eq!(st.scroll_anchor, None);
    assert_eq!(st.unseen_new_items, 0);

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn streaming_and_tool_updates_do_not_jump_viewport_while_scrolled_up() {
    let ws = temp_ws("streaming-tool-anchor");
    let mut st = make_state(&ws).await;
    let (tx, _rx) = mpsc::channel::<WorkerCmd>();
    let abort = Arc::new(AtomicBool::new(false));

    // Seed an initial tool call above where we'll anchor, plus enough items to scroll.
    st.apply_worker_event(WorkerEvent::ToolStart {
        id: "earlier-tool".into(),
        name: "read_file".into(),
        summary: r#"{"path":"a.rs"}"#.into(),
        path: Some("a.rs".into()),
    });
    for i in 0..24 {
        st.push_item(TranscriptKind::Assistant, format!("ROW_{i:02} body text"));
    }

    let mut term = Terminal::new(TestBackend::new(80, 18)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert!(st.is_following_bottom());

    // Manually scroll up with PageUp x 2 so an earlier ROW is at the top of the viewport.
    st.handle_key(KeyEvent::from(KeyCode::PageUp), &tx, &abort);
    st.handle_key(KeyEvent::from(KeyCode::PageUp), &tx, &abort);
    term.draw(|f| draw_ui(f, &mut st)).unwrap();

    let anchored_top_rows = top_rows_text(&term, 4);
    let pinned_anchor = st
        .scroll_anchor
        .expect("anchor must be pinned after PageUp");
    assert!(
        anchored_top_rows.contains("ROW_"),
        "expected an earlier ROW at top of viewport, got:\n{anchored_top_rows}"
    );

    // 1) Update the earlier tool card ABOVE the viewport with a long wrapping result.
    st.apply_worker_event(WorkerEvent::ToolResult {
        id: "earlier-tool".into(),
        name: "read_file".into(),
        ok: true,
        summary: "long result ".repeat(20),
    });
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert_eq!(
        top_rows_text(&term, 4),
        anchored_top_rows,
        "updating a tool card above the viewport must not cause a scroll jump"
    );
    assert_eq!(st.scroll_anchor, Some(pinned_anchor));

    // 2) Stream assistant deltas + ToolStart + ToolResult + TurnFinished below the viewport.
    st.busy = true;
    st.apply_worker_event(WorkerEvent::Delta("Hello ".into()));
    st.apply_worker_event(WorkerEvent::Delta("from streaming ".into()));
    st.apply_worker_event(WorkerEvent::Delta("assistant!".into()));
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert_eq!(top_rows_text(&term, 4), anchored_top_rows);
    assert_eq!(
        st.unseen_new_items, 1,
        "multiple deltas in one streaming message should count as 1 unseen item"
    );

    st.apply_worker_event(WorkerEvent::ToolStart {
        id: "live-tool".into(),
        name: "run_terminal_cmd".into(),
        summary: r#"{"command":"cargo test"}"#.into(),
        path: None,
    });
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert_eq!(top_rows_text(&term, 4), anchored_top_rows);
    assert_eq!(
        st.unseen_new_items, 2,
        "flushing already-counted stream + ToolStart should total 2 unseen items"
    );

    let transcript_len_after_start = st.transcript.len();
    st.apply_worker_event(WorkerEvent::ToolResult {
        id: "live-tool".into(),
        name: "run_terminal_cmd".into(),
        ok: true,
        summary: "all 42 tests passed in 0.8s".into(),
    });
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert_eq!(
        st.transcript.len(),
        transcript_len_after_start,
        "ToolResult should update existing tool transcript item in-place"
    );
    assert_eq!(top_rows_text(&term, 4), anchored_top_rows);
    assert_eq!(st.scroll_anchor, Some(pinned_anchor));

    st.apply_worker_event(WorkerEvent::TurnFinished {
        ok: true,
        cancelled: false,
        message: "Final summary message".into(),
        provider: "ollama".into(),
        model: "llama3.2".into(),
        context_window: 128_000,
        tokens_est: 100,
        mode_label: "supervised".into(),
        route_label: String::new(),
    });
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert_eq!(top_rows_text(&term, 4), anchored_top_rows);
    assert_eq!(st.scroll_anchor, Some(pinned_anchor));
    assert_eq!(st.unseen_new_items, 3);

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn render_new_message_indicator_jump_to_latest_and_resize_reflow() {
    let ws = temp_ws("indicator-jump-resize");
    let mut st = make_state(&ws).await;
    let (tx, _rx) = mpsc::channel::<WorkerCmd>();
    let abort = Arc::new(AtomicBool::new(false));

    for i in 0..25 {
        let filler = "alpha beta gamma delta epsilon zeta ".repeat(2);
        st.push_item(TranscriptKind::Assistant, format!("ITEM_{i:02} {filler}"));
    }

    let mut term = Terminal::new(TestBackend::new(100, 20)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();

    // Scroll up with mouse wheel and verify no indicator yet while unseen_new_items == 0
    for _ in 0..5 {
        st.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: 10,
                row: 5,
                modifiers: KeyModifiers::NONE,
            },
            &tx,
            &abort,
        );
    }
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert!(!buffer_text(&term).contains("new message"));
    assert!(st.click_regions.jump_to_latest_btn.is_none());

    let anchor_before_resize = st
        .scroll_anchor
        .expect("anchor must exist when scrolled up");
    let expected_tag = format!("ITEM_{:02}", anchor_before_resize.item_index);
    assert!(
        top_rows_text(&term, 4).contains(&expected_tag)
            || buffer_text(&term).contains(&expected_tag),
        "anchored item {expected_tag} should be visible"
    );

    // Append 1 new message -> singular indicator
    st.push_item(TranscriptKind::Assistant, "LATEST_ONE");
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let view_1 = buffer_text(&term);
    assert!(
        view_1.contains("↓ 1 new message (End)"),
        "expected singular indicator, got:\n{view_1}"
    );
    assert!(st.click_regions.jump_to_latest_btn.is_some());

    // Append 2 more -> plural indicator
    st.push_item(TranscriptKind::System, "LATEST_TWO");
    st.push_item(TranscriptKind::Error, "LATEST_THREE");
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let view_3 = buffer_text(&term);
    assert!(
        view_3.contains("↓ 3 new messages (End)"),
        "expected plural indicator, got:\n{view_3}"
    );

    // Resize terminal narrower (reflow) and verify logical anchor item stays at top of viewport
    let mut narrow_term = Terminal::new(TestBackend::new(60, 20)).unwrap();
    narrow_term.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert_eq!(
        st.scroll_anchor.map(|a| a.item_index),
        Some(anchor_before_resize.item_index),
        "narrow resize must preserve anchored item_index"
    );
    let narrow_view = buffer_text(&narrow_term);
    assert!(
        narrow_view.contains(&expected_tag),
        "anchored item {expected_tag} must remain visible after narrow reflow:\n{narrow_view}"
    );
    assert!(narrow_view.contains("↓ 3 new messages (End)"));

    // Click the indicator pill to jump to latest
    let pill = st
        .click_regions
        .jump_to_latest_btn
        .expect("pill click region should be recorded");
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: pill.x + 1,
            row: pill.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: pill.x + 1,
            row: pill.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    assert!(st.is_following_bottom());
    assert_eq!(st.unseen_new_items, 0);
    assert_eq!(st.scroll_anchor, None);

    narrow_term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let jumped_view = buffer_text(&narrow_term);
    assert!(jumped_view.contains("LATEST_THREE"));
    assert!(!jumped_view.contains("new message"));

    // Scroll up again, append an item, and jump to latest via End key
    st.handle_key(KeyEvent::from(KeyCode::PageUp), &tx, &abort);
    st.push_item(TranscriptKind::Assistant, "LATEST_FOUR");
    narrow_term.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert_eq!(st.unseen_new_items, 1);

    st.handle_key(KeyEvent::from(KeyCode::End), &tx, &abort);
    assert!(st.is_following_bottom());
    assert_eq!(st.unseen_new_items, 0);
    assert_eq!(st.scroll_anchor, None);

    // Subsequent appends follow bottom again
    st.push_item(TranscriptKind::Assistant, "LATEST_FIVE");
    narrow_term.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert!(st.is_following_bottom());
    assert!(buffer_text(&narrow_term).contains("LATEST_FIVE"));

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn page_scroll_home_jump_and_history_navigation_work_together() {
    let ws = temp_ws("page-home-history");
    let ep = LlmEndpoint {
        id: "ep-main".into(),
        name: "Ollama".into(),
        kind: ProviderKind::Ollama,
        base_url: "http://127.0.0.1:11434".into(),
        model: "llama3.2".into(),
        api_key: None,
        capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
    };
    let mut ctx = AgentRuntimeContext::new(&ws, ep, false, false).await;
    ctx.messages.push(serde_json::json!({"role": "user", "content": "first prompt"}));
    ctx.messages.push(serde_json::json!({"role": "assistant", "content": "first reply"}));
    ctx.messages.push(serde_json::json!({"role": "user", "content": "/model"}));
    ctx.messages.push(serde_json::json!({"role": "user", "content": "/model"}));
    ctx.messages.push(serde_json::json!({"role": "user", "content": "latest prompt"}));
    let mut st = TuiState::new(&ws, &ctx, TuiTheme::Dark);
    st.modal = OverlayModal::None;
    assert_eq!(
        st.prompt_history,
        vec!["first prompt", "/model", "latest prompt"],
        "resumed session must seed deduplicated prompt_history"
    );

    let (tx, _rx) = mpsc::channel::<WorkerCmd>();
    let abort = Arc::new(AtomicBool::new(false));

    // Up/Down browsing must continue through /model without autocomplete hijacking
    st.handle_key(KeyEvent::from(KeyCode::Up), &tx, &abort);
    assert_eq!(st.input, "latest prompt");
    st.handle_key(KeyEvent::from(KeyCode::Up), &tx, &abort);
    assert_eq!(st.input, "/model");
    st.handle_key(KeyEvent::from(KeyCode::Up), &tx, &abort);
    assert_eq!(st.input, "first prompt");
    st.handle_key(KeyEvent::from(KeyCode::Down), &tx, &abort);
    assert_eq!(st.input, "/model");
    st.handle_key(KeyEvent::from(KeyCode::Down), &tx, &abort);
    assert_eq!(st.input, "latest prompt");
    st.handle_key(KeyEvent::from(KeyCode::Down), &tx, &abort);
    assert_eq!(st.input, "");
    assert_eq!(st.history_index, None);

    // Viewport page scroll, Home to top, End to bottom
    for i in 0..40 {
        st.push_item(TranscriptKind::Assistant, format!("HIST_{i:02}"));
    }
    let mut term = Terminal::new(TestBackend::new(80, 30)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert!(st.page_scroll_step() > 6, "page scroll should scale with viewport height");

    st.handle_key(KeyEvent::from(KeyCode::PageUp), &tx, &abort);
    let after_page_up = st.scroll_from_bottom;
    assert_eq!(after_page_up, st.page_scroll_step());

    st.handle_key(KeyEvent::from(KeyCode::Home), &tx, &abort);
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert!(st.scroll_from_bottom >= after_page_up);
    assert!(
        buffer_text(&term).contains("first prompt"),
        "Home on empty input should jump to top of transcript"
    );

    st.handle_key(KeyEvent::from(KeyCode::End), &tx, &abort);
    assert!(st.is_following_bottom());

    let _ = std::fs::remove_dir_all(&ws);
}
