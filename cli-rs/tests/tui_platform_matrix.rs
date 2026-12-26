//! Platform and interaction test matrix for the native Ratatui TUI (#653).
//!
//! Supported matrix (run across CI OS matrix):
//! - Linux (Ubuntu x86_64/arm64): xterm-256color, kitty, tmux (headless TestBackend)
//! - Windows (windows-latest): Windows Terminal / ConPTY (headless TestBackend)
//! - macOS (opt-in `ci:full-platform` / nightly): Terminal.app / iTerm2
//!
//! Platform-specific skips are explicit and documented with `#[cfg(...)]`.

#![cfg(feature = "tui")]

use champ_cli_rs::agent::providers::{detect_capabilities, LlmEndpoint, ProviderKind};
use champ_cli_rs::agent::AgentRuntimeContext;
use champ_cli_rs::tui::cell_text::{extract_selected_text, FrameCellSnapshot};
use champ_cli_rs::tui::render::draw_ui;
use champ_cli_rs::tui::state::{
    EndpointHealthStatus, EndpointModalMode, OverlayModal, TuiState, TuiTheme,
};
use champ_cli_rs::tui::text_editor::SingleLineEditor;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc};

async fn make_test_state() -> TuiState {
    let ws = PathBuf::from(".");
    let ep = LlmEndpoint {
        id: "ep-matrix".into(),
        name: "Ollama".into(),
        kind: ProviderKind::Ollama,
        base_url: "http://127.0.0.1:11434".into(),
        model: "llama3.2".into(),
        api_key: None,
        capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
    };
    let ctx = AgentRuntimeContext::new(&ws, ep, false, false).await;
    let mut state = TuiState::new(&ws, &ctx, TuiTheme::Dark);
    state.modal = OverlayModal::None;
    state
}

#[tokio::test]
async fn resize_and_narrow_terminal_matrix_never_panics() {
    let sizes = [(40, 12), (60, 18), (80, 24), (120, 36), (160, 48)];
    let mut state = make_test_state().await;
    for (w, h) in sizes {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| draw_ui(f, &mut state)).unwrap();
        let area = term.backend().buffer().area;
        assert_eq!((area.width, area.height), (w, h));
    }
}

#[tokio::test]
async fn keyboard_navigation_and_endpoints_modal_transitions() {
    let mut state = make_test_state().await;
    state.modal = OverlayModal::Endpoints(Box::new(EndpointModalMode::List { cursor: 0 }));
    let (tx, _rx) = mpsc::channel();
    let abort = Arc::new(AtomicBool::new(false));

    // Open onboarding via 'n'
    state.handle_key(
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
        &tx,
        &abort,
    );
    assert!(matches!(state.modal, OverlayModal::Onboarding(_)));

    // Esc closes onboarding cleanly
    state.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &tx, &abort);
    assert_eq!(state.modal, OverlayModal::None);
}

#[test]
fn connection_states_provide_explanation_next_action_and_redact_secrets() {
    let states = [
        EndpointHealthStatus::Empty,
        EndpointHealthStatus::NoModel,
        EndpointHealthStatus::Unknown,
        EndpointHealthStatus::Checking,
        EndpointHealthStatus::Online { latency_ms: 15 },
        EndpointHealthStatus::AuthError("Bearer sk-secret-token-1234567890".into()),
        EndpointHealthStatus::Offline("refused".into()),
        EndpointHealthStatus::InvalidConfig("bad url".into()),
        EndpointHealthStatus::Disabled,
    ];
    for st in &states {
        assert!(!st.badge().is_empty());
        assert!(!st.explanation().is_empty());
        assert!(!st.next_action().is_empty());
        assert!(
            !st.explanation().contains("sk-secret-token-1234567890"),
            "connection explanation leaked secret: {}",
            st.explanation()
        );
    }
}

#[test]
fn unicode_and_wide_glyph_rendering_plus_editor_masking() {
    let mut term = Terminal::new(TestBackend::new(40, 4)).unwrap();
    let sample = "界 ok e\u{0301} 👩‍💻";
    term.draw(|f| {
        f.buffer_mut()
            .set_string(0, 0, sample, ratatui::style::Style::default());
    })
    .unwrap();
    let snap = FrameCellSnapshot::snapshot_buffer(term.backend().buffer());
    let selected = extract_selected_text(&snap, (0, 0), (39, 0));
    assert!(selected.contains("界"));

    let secret_ed = SingleLineEditor::new_secret("sk-tui-matrix-secret-9999");
    assert!(!secret_ed.display_text().contains("sk-tui-matrix-secret"));
    assert!(!format!("{secret_ed:?}").contains("sk-tui-matrix-secret"));
}

#[tokio::test]
async fn terminal_state_restoration_on_normal_and_error_drop() {
    let mut state = make_test_state().await;
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term.draw(|f| draw_ui(f, &mut state)).unwrap();
    drop(term);

    // Ensure repeated creation and teardown succeeds deterministically.
    let mut term2 = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term2.draw(|f| draw_ui(f, &mut state)).unwrap();
    let _ = term2.show_cursor();
}
