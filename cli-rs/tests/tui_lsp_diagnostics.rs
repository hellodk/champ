#![cfg(feature = "tui")]

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc};

use champ_cli_rs::agent::providers::{detect_capabilities, LlmEndpoint, ProviderKind};
use champ_cli_rs::agent::tools::TodoItem;
use champ_cli_rs::agent::AgentRuntimeContext;
use champ_cli_rs::lsp_manager::{
    LspDiagnosticEntry, LspDiagnosticSeverity, LspDiagnosticsSnapshot, LspDiagnosticsStatus,
    LspServerState, LspServerStatus,
};
use champ_cli_rs::tui::cockpit_render::lsp_inspector_lines;
use champ_cli_rs::tui::render::draw_ui;
use champ_cli_rs::tui::state::{
    format_lsp_details, format_lsp_summary, ActiveInspector, OverlayModal, TuiState, TuiTheme,
    WorkerCmd, WorkerEvent, MAX_LSP_DIAGNOSTICS_RENDERED, MAX_LSP_DIAGNOSTIC_MSG_CHARS,
    MAX_LSP_INSPECTOR_BYTES,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn temp_ws(tag: &str) -> PathBuf {
    let ws = std::env::temp_dir().join(format!("champ-lsp-diag-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&ws);
    std::fs::create_dir_all(&ws).unwrap();
    ws
}

fn build_state(ws: &Path) -> TuiState {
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
    let mut st = TuiState::new(ws, &ctx, TuiTheme::Light);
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

fn sample_diagnostics() -> Vec<LspDiagnosticEntry> {
    vec![
        LspDiagnosticEntry {
            file: "src/main.rs".into(),
            line: 42,
            column: 10,
            severity: LspDiagnosticSeverity::Error,
            message: "mismatched types: expected u32, found String".into(),
            server_id: Some("rust".into()),
        },
        LspDiagnosticEntry {
            file: "src/lib.rs".into(),
            line: 18,
            column: 5,
            severity: LspDiagnosticSeverity::Warning,
            message: "unused variable: count".into(),
            server_id: Some("rust".into()),
        },
        LspDiagnosticEntry {
            file: "src/util.rs".into(),
            line: 7,
            column: 1,
            severity: LspDiagnosticSeverity::Info,
            message: "consider deriving Default".into(),
            server_id: Some("rust".into()),
        },
        LspDiagnosticEntry {
            file: "src/util.rs".into(),
            line: 12,
            column: 3,
            severity: LspDiagnosticSeverity::Hint,
            message: "inlay hint available".into(),
            server_id: Some("rust".into()),
        },
    ]
}

fn apply_healthy_server(st: &mut TuiState) {
    let statuses = vec![LspServerStatus {
        id: "rust".into(),
        command: "rust-analyzer".into(),
        running: true,
        state: LspServerState::Ready,
        root: Some(".".into()),
        diagnostics_files: 2,
        error: None,
    }];
    st.apply_worker_event(WorkerEvent::IntegrationsSync {
        mcp_summary: "0 configured".into(),
        lsp_summary: format_lsp_summary(&statuses),
        mcp_details: Vec::new(),
        lsp_details: format_lsp_details(&statuses),
    });
}

#[test]
fn lsp_diagnostics_states_loading_empty_ready_stale_and_error_recovery() {
    let ws = temp_ws("states");
    let mut st = build_state(&ws);
    let mut term = Terminal::new(TestBackend::new(120, 36)).unwrap();

    // 1. Initial state is Loading; split rail stays visible on wide terminals, no composer LSP badge.
    assert_eq!(st.lsp_diagnostics.status, LspDiagnosticsStatus::Loading);
    assert!(st.should_show_context_rail(120));
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let rest_loading = buffer_text(&term);
    assert!(rest_loading.contains("CONTEXT"));
    assert!(rest_loading
        .lines()
        .filter(|line| line.contains("supervised"))
        .all(|line| !line.contains("LSP ")));

    // Inspector explicitly renders LOADING state.
    st.active_inspector = ActiveInspector::Lsp;
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let loading_text = buffer_text(&term);
    assert!(loading_text.contains("Diagnostics [LOADING]"));
    assert!(loading_text.contains("Loading diagnostics"));

    // 2. Empty state is explicit and keeps cockpit compact at rest.
    apply_healthy_server(&mut st);
    st.apply_worker_event(WorkerEvent::LspDiagnosticsSync {
        snapshot: LspDiagnosticsSnapshot::empty(),
    });
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let empty_text = buffer_text(&term);
    assert!(empty_text.contains("Diagnostics [EMPTY]"));
    assert!(empty_text.contains("No diagnostics"));
    assert!(empty_text.contains("rust-analyzer"));

    // 3. Ready state with error/warning/info/hint renders file:line:col, severity, message, and badge.
    let items = sample_diagnostics();
    st.apply_worker_event(WorkerEvent::LspDiagnosticsSync {
        snapshot: LspDiagnosticsSnapshot {
            status: LspDiagnosticsStatus::Ready,
            total_count: items.len(),
            items,
        },
    });
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let ready_text = buffer_text(&term);
    assert!(ready_text.contains("Diagnostics [READY]"));
    assert!(ready_text.contains("1 error(s), 1 warning(s), 1 info, 1 hint(s)"));
    assert!(ready_text.contains("[error] src/main.rs:42:10"));
    assert!(ready_text.contains("mismatched types: expected u32, found String"));
    assert!(ready_text.contains("[warning] src/lib.rs:18:5"));
    assert!(ready_text.contains("unused variable: count"));
    assert!(ready_text.contains("[info] src/util.rs:7:1"));
    assert!(ready_text.contains("[hint] src/util.rs:12:3"));
    assert!(ready_text.contains("LSP 1E 1W"));

    // 4. Stale transition when a file-editing tool completes.
    st.apply_worker_event(WorkerEvent::ToolResult {
        id: "c1".into(),
        name: "edit_file".into(),
        ok: true,
        summary: "updated src/main.rs".into(),
    });
    assert_eq!(st.lsp_diagnostics.status, LspDiagnosticsStatus::Stale);
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let stale_text = buffer_text(&term);
    assert!(stale_text.contains("Diagnostics [STALE]"));
    assert!(stale_text.contains("Cached diagnostics are stale"));
    assert!(stale_text.contains("lsp_diagnostics"));
    assert!(stale_text.contains("wait_for_diagnostics"));
    assert!(!stale_text.contains("re-syncing"));
    assert!(stale_text.contains("LSP stale 1E 1W"));

    // 5. ServerError state sets attention_reason and renders SERVER ERROR.
    st.apply_worker_event(WorkerEvent::LspDiagnosticsSync {
        snapshot: LspDiagnosticsSnapshot {
            status: LspDiagnosticsStatus::ServerError {
                message: "rust-analyzer exited unexpectedly".into(),
            },
            items: Vec::new(),
            total_count: 0,
        },
    });
    assert!(st
        .attention_reason
        .as_deref()
        .is_some_and(|r| r.starts_with("LSP error:")));
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let err_text = buffer_text(&term);
    assert!(err_text.contains("Diagnostics [SERVER ERROR]"));
    assert!(err_text.contains("rust-analyzer exited unexpectedly"));
    assert!(err_text.contains("LSP err"));

    // 6. Recovery clears LSP attention_reason and returns to clean EMPTY state.
    st.apply_worker_event(WorkerEvent::LspDiagnosticsSync {
        snapshot: LspDiagnosticsSnapshot::empty(),
    });
    assert!(st.attention_reason.is_none());
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let recovered_text = buffer_text(&term);
    assert!(recovered_text.contains("Diagnostics [EMPTY]"));
    assert!(!recovered_text.contains("SERVER ERROR"));

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn wide_and_narrow_render_with_context_drawer_and_diagnostics() {
    let ws = temp_ws("wide-narrow");
    let mut st = build_state(&ws);
    apply_healthy_server(&mut st);
    let items = sample_diagnostics();
    st.apply_worker_event(WorkerEvent::LspDiagnosticsSync {
        snapshot: LspDiagnosticsSnapshot {
            status: LspDiagnosticsStatus::Ready,
            total_count: items.len(),
            items,
        },
    });
    // Add a plan item so split rail auto-surfaces at wide widths (>= 100 cols).
    st.plan_items.push(TodoItem {
        id: "p1".into(),
        content: "Fix type mismatch".into(),
        status: "in_progress".into(),
    });

    // Wide (>= 100 cols): split context rail shows LSP + Diags summary alongside Chat.
    let mut wide = Terminal::new(TestBackend::new(120, 36)).unwrap();
    assert!(st.should_show_context_rail(120));
    wide.draw(|f| draw_ui(f, &mut st)).unwrap();
    let wide_text = buffer_text(&wide);
    assert!(wide_text.contains("CONTEXT"));
    assert!(wide_text.contains("Diags"));
    assert!(wide_text.contains("1E 1W"));
    assert!(wide_text.contains("LSP 1E 1W"));

    // Wide with LSP inspector active: both inspector and split context rail render cleanly.
    st.active_inspector = ActiveInspector::Lsp;
    wide.draw(|f| draw_ui(f, &mut st)).unwrap();
    let wide_insp = buffer_text(&wide);
    assert!(wide_insp.contains("Back to Chat"));
    assert!(wide_insp.contains("src/main.rs:42:10"));
    assert!(wide_insp.contains("CONTEXT"));

    // Narrow (< 80 cols): split rail hidden at rest, compact diagnostic badge still visible.
    st.active_inspector = ActiveInspector::Chat;
    st.rail_overlay_open = false;
    let mut narrow = Terminal::new(TestBackend::new(76, 28)).unwrap();
    assert!(!st.should_show_context_rail(76));
    narrow.draw(|f| draw_ui(f, &mut st)).unwrap();
    let narrow_rest = buffer_text(&narrow);
    assert!(!narrow_rest.contains("CONTEXT"));
    assert!(narrow_rest.contains("LSP 1E 1W"));

    // Narrow with Context Drawer (^B) open: drawer shows LSP and Diags rows.
    st.rail_overlay_open = true;
    narrow.draw(|f| draw_ui(f, &mut st)).unwrap();
    let narrow_drawer = buffer_text(&narrow);
    assert!(narrow_drawer.contains("CONTEXT"));
    assert!(narrow_drawer.contains("Diags"));
    assert!(narrow_drawer.contains("1E 1W"));

    // Narrow with LSP inspector open: renders diagnostics without overflow.
    st.rail_overlay_open = false;
    st.active_inspector = ActiveInspector::Lsp;
    narrow.draw(|f| draw_ui(f, &mut st)).unwrap();
    let narrow_insp = buffer_text(&narrow);
    assert!(narrow_insp.contains("Back to Chat"));
    assert!(narrow_insp.contains("src/main.rs:42:10"));
    assert!(narrow_insp.contains("Diagnostics [READY]"));

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn open_and_close_lsp_inspector_via_action_palette_and_context_drawer() {
    let ws = temp_ws("events-nav");
    let mut st = build_state(&ws);
    let (tx, rx) = mpsc::channel::<WorkerCmd>();
    let abort = Arc::new(AtomicBool::new(false));

    // 1. Open via Action Palette (^P -> "lsp" -> Enter) at wide width.
    st.last_term_width = 120;
    st.handle_key(
        KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
        &tx,
        &abort,
    );
    assert!(matches!(st.modal, OverlayModal::ActionPalette { .. }));
    for ch in ['l', 's', 'p'] {
        st.handle_key(KeyEvent::from(KeyCode::Char(ch)), &tx, &abort);
    }
    st.handle_key(KeyEvent::from(KeyCode::Enter), &tx, &abort);
    assert_eq!(st.modal, OverlayModal::None);
    assert_eq!(st.active_inspector, ActiveInspector::Lsp);
    assert!(matches!(rx.try_recv(), Ok(WorkerCmd::SyncIntegrations)));

    // Esc returns to Chat.
    st.handle_key(KeyEvent::from(KeyCode::Esc), &tx, &abort);
    assert_eq!(st.active_inspector, ActiveInspector::Chat);

    // 2. Open via Action Palette searching "diag" at narrow width (< 80 cols).
    st.last_term_width = 74;
    st.rail_overlay_open = true;
    st.handle_key(
        KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
        &tx,
        &abort,
    );
    for ch in ['d', 'i', 'a', 'g'] {
        st.handle_key(KeyEvent::from(KeyCode::Char(ch)), &tx, &abort);
    }
    st.handle_key(KeyEvent::from(KeyCode::Enter), &tx, &abort);
    assert_eq!(st.active_inspector, ActiveInspector::Lsp);
    assert!(!st.rail_overlay_open);
    assert!(matches!(rx.try_recv(), Ok(WorkerCmd::SyncIntegrations)));

    // Esc returns to Chat.
    st.handle_key(KeyEvent::from(KeyCode::Esc), &tx, &abort);
    assert_eq!(st.active_inspector, ActiveInspector::Chat);

    // 3. Open via ^B narrow drawer + clicking LSP/Diags row, then Esc returns to Chat.
    let mut narrow = Terminal::new(TestBackend::new(76, 28)).unwrap();
    st.handle_key(
        KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL),
        &tx,
        &abort,
    );
    assert!(st.rail_overlay_open);
    narrow.draw(|f| draw_ui(f, &mut st)).unwrap();
    let lsp_rect = st
        .click_regions
        .rail_rows
        .iter()
        .find(|(_, insp)| *insp == ActiveInspector::Lsp)
        .map(|(r, _)| *r)
        .expect("LSP/Diags click region in narrow drawer");
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: lsp_rect.x + 1,
            row: lsp_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    st.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: lsp_rect.x + 1,
            row: lsp_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &tx,
        &abort,
    );
    assert_eq!(st.active_inspector, ActiveInspector::Lsp);
    assert!(!st.rail_overlay_open);
    assert!(matches!(rx.try_recv(), Ok(WorkerCmd::SyncIntegrations)));

    st.handle_key(KeyEvent::from(KeyCode::Esc), &tx, &abort);
    assert_eq!(st.active_inspector, ActiveInspector::Chat);

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn lsp_diagnostics_redacts_secrets_and_bounds_rendered_output() {
    let ws = temp_ws("redact-bound");
    let mut st = build_state(&ws);

    let secret_bearer = "Bearer super_secret_token_987654321";
    let secret_openai = "sk-proj-secretKeyValue1234567890abcd";
    let secret_github = "ghp_1234567890abcdef1234567890abcdef";
    let huge_suffix = "X".repeat(MAX_LSP_DIAGNOSTIC_MSG_CHARS + 120);

    // 1. Secret redaction in diagnostic messages + ServerError + server details.
    let mut items = vec![
        LspDiagnosticEntry {
            file: format!(
                "src/{}-{secret_openai}.rs",
                "P".repeat(MAX_LSP_INSPECTOR_BYTES + 120)
            ),
            line: 10,
            column: 2,
            severity: LspDiagnosticSeverity::Error,
            message: format!("invalid header {secret_bearer}\nspoofed line {secret_openai}"),
            server_id: Some("rust".into()),
        },
        LspDiagnosticEntry {
            file: "src/client.rs".into(),
            line: 25,
            column: 4,
            severity: LspDiagnosticSeverity::Warning,
            message: format!("token leak {secret_github} {huge_suffix}"),
            server_id: Some("rust".into()),
        },
    ];

    // 2. Add many extra items to exceed MAX_LSP_DIAGNOSTICS_RENDERED and verify bounding.
    let total_items = MAX_LSP_DIAGNOSTICS_RENDERED + 40;
    for idx in 2..total_items {
        items.push(LspDiagnosticEntry {
            file: format!("src/mod_{idx}.rs"),
            line: (idx + 1) as u32,
            column: 1,
            severity: LspDiagnosticSeverity::Warning,
            message: format!("warning #{idx}: {}", "Y".repeat(160)),
            server_id: Some("rust".into()),
        });
    }

    st.apply_worker_event(WorkerEvent::LspDiagnosticsSync {
        snapshot: LspDiagnosticsSnapshot {
            status: LspDiagnosticsStatus::ServerError {
                message: format!("auth failed with {secret_openai}"),
            },
            total_count: items.len(),
            items,
        },
    });
    st.lsp_details = format_lsp_details(&[LspServerStatus {
        id: "rust".into(),
        command: "rust-analyzer".into(),
        running: false,
        state: LspServerState::Unhealthy,
        root: None,
        diagnostics_files: 0,
        error: Some(format!("crash with {secret_github}")),
    }]);
    assert!(
        st.lsp_details[0].contains("unhealthy"),
        "expected unhealthy state in formatted LSP detail, got: {}",
        st.lsp_details[0]
    );
    st.lsp_details.extend(
        (0..100).map(|idx| format!("server-{idx} {}", "D".repeat(MAX_LSP_DIAGNOSTIC_MSG_CHARS))),
    );

    let lines = lsp_inspector_lines(&st);
    let rendered: String = lines
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");

    // No raw secrets leaked anywhere in diagnostics, server error, or server details.
    assert!(!rendered.contains("super_secret_token_987654321"));
    assert!(!rendered.contains("secretKeyValue1234567890abcd"));
    assert!(!rendered.contains("ghp_1234567890abcdef1234567890abcdef"));
    assert!(rendered.contains("[REDACTED]"));

    // Bounded item count and bounded total byte length with explicit truncation notice.
    let diag_line_count = rendered
        .lines()
        .filter(|l| l.starts_with("  [error]") || l.starts_with("  [warning]"))
        .count();
    assert!(diag_line_count <= MAX_LSP_DIAGNOSTICS_RENDERED);
    assert!(rendered.contains("output bounded"));
    assert!(rendered.contains("server details omitted"));
    assert!(
        rendered.len() <= MAX_LSP_INSPECTOR_BYTES + 1024,
        "rendered inspector output should stay bounded, got {} bytes",
        rendered.len()
    );

    let _ = std::fs::remove_dir_all(&ws);
}
