#![cfg(feature = "tui")]

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc};

use champ_cli_rs::agent::providers::{detect_capabilities, LlmEndpoint, ProviderKind};
use champ_cli_rs::agent::AgentRuntimeContext;
use champ_cli_rs::tui::render::draw_ui;
use champ_cli_rs::tui::state::{
    OnboardSavedInfo, OnboardingStep, OverlayModal, TuiState, TuiTheme, WorkerCmd, WorkerEvent,
};
use champ_cli_rs::tui::worker::{execute_onboard_probe, execute_onboard_save};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("champ-r3-onboard-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn spawn_mock_http_server(
    handler: impl Fn(String) -> (u16, String) + Send + Sync + 'static,
) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let h = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let (status, body) = h(req);
                let reason = match status {
                    200 => "OK",
                    401 => "Unauthorized",
                    404 => "Not Found",
                    _ => "Error",
                };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });
    format!("http://{addr}")
}

fn make_tui_state(ws: &std::path::Path) -> TuiState {
    let ep = LlmEndpoint {
        id: "ep-init".into(),
        name: "init".into(),
        kind: ProviderKind::Ollama,
        base_url: "http://127.0.0.1:11434".into(),
        model: "init-model".into(),
        api_key: None,
        capabilities: detect_capabilities(ProviderKind::Ollama, "init-model", None),
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let ctx = rt.block_on(AgentRuntimeContext::new(ws, ep, false, false));
    let mut st = TuiState::new(ws, &ctx, TuiTheme::Light);
    st.modal = OverlayModal::Onboarding(TuiState::fresh_onboarding_state());
    st
}

fn buffer_text(term: &Terminal<TestBackend>) -> String {
    let buf = term.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

#[test]
fn tui_onboarding_anonymous_ollama_auto_mode_and_embed_only_block() {
    let _guard = champ_cli_rs::security::TEST_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let home = temp_dir("ollama-home");
    let ws = temp_dir("ollama-ws");
    let prev_home = std::env::var("CHAMP_HOME").ok();
    std::env::set_var("CHAMP_HOME", &home);

    let rt = tokio::runtime::Runtime::new().unwrap();
    let url = rt.block_on(spawn_mock_http_server(|req| {
        if req.starts_with("GET /api/tags") {
            (
                200,
                r#"{"models":[{"name":"qwen3-coder:30b"},{"name":"nomic-embed-text:latest"}]}"#
                    .into(),
            )
        } else {
            (404, "{}".into())
        }
    }));

    let mut st = make_tui_state(&ws);
    let (tx, rx) = mpsc::channel::<WorkerCmd>();
    let abort = Arc::new(AtomicBool::new(false));

    // Set URL in Step 1 and press Enter
    if let OverlayModal::Onboarding(ref mut ob) = st.modal {
        ob.url_input = url.clone();
    }
    st.handle_key(KeyEvent::from(KeyCode::Enter), &tx, &abort);

    let cmd = rx.try_recv().expect("expected OnboardProbe cmd");
    let (probe_url, probe_key, probe_env) = match cmd {
        WorkerCmd::OnboardProbe {
            url,
            api_key,
            api_key_env,
        } => (url, api_key, api_key_env),
        _ => panic!("expected OnboardProbe"),
    };
    let snap = execute_onboard_probe(&probe_url, probe_key.as_deref(), probe_env.as_deref())
        .expect("probe should succeed");
    assert_eq!(snap.protocol, "ollama");
    assert!(!snap.auth_required);
    assert!(snap.models[0].is_auto);
    assert!(snap
        .models
        .iter()
        .any(|m| m.id == "qwen3-coder:30b" && !m.embed_only));
    assert!(snap
        .models
        .iter()
        .any(|m| m.id == "nomic-embed-text:latest" && m.embed_only));

    st.apply_worker_event(WorkerEvent::OnboardProbeResult(Ok(snap)));

    // Render Step 3 SelectModel and verify capability badges + Auto Mode
    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let rendered = buffer_text(&term);
    assert!(rendered.contains("Auto Mode"));
    assert!(rendered.contains("qwen3-coder:30b"));
    assert!(rendered.contains("embed-only"));

    // Navigating to embed-only model and pressing Enter must be blocked with a clear error!
    st.handle_key(KeyEvent::from(KeyCode::Down), &tx, &abort); // qwen3-coder:30b
    st.handle_key(KeyEvent::from(KeyCode::Down), &tx, &abort); // nomic-embed-text:latest
    st.handle_key(KeyEvent::from(KeyCode::Enter), &tx, &abort);
    assert!(
        rx.try_recv().is_err(),
        "embed-only selection must not dispatch OnboardSave"
    );
    if let OverlayModal::Onboarding(ref ob) = st.modal {
        assert!(ob
            .error_banner
            .as_deref()
            .unwrap_or("")
            .contains("embeddings-only"));
        assert!(matches!(ob.step, OnboardingStep::SelectModel { .. }));
    } else {
        panic!("expected Onboarding modal to remain open");
    }

    // Move back up to row 0 (Auto Mode) and press Enter -> dispatches OnboardSave
    st.handle_key(KeyEvent::from(KeyCode::Up), &tx, &abort);
    st.handle_key(KeyEvent::from(KeyCode::Up), &tx, &abort);
    st.handle_key(KeyEvent::from(KeyCode::Enter), &tx, &abort);

    let save_cmd = rx.try_recv().expect("expected OnboardSave cmd");
    let saved = match save_cmd {
        WorkerCmd::OnboardSave {
            url,
            protocol,
            name,
            classified_models,
            selected,
            api_key,
            api_key_env,
        } => {
            // Also assert backend save_onboarded_endpoint blocks embed-only directly
            assert!(execute_onboard_save(
                &url,
                &protocol,
                &name,
                &classified_models,
                Some("nomic-embed-text:latest"),
                None,
                None,
            )
            .is_err());

            execute_onboard_save(
                &url,
                &protocol,
                &name,
                &classified_models,
                selected.as_deref(),
                api_key.as_deref(),
                api_key_env.as_deref(),
            )
            .expect("Auto Mode save should succeed")
        }
        _ => panic!("expected OnboardSave"),
    };
    assert_eq!(saved.protocol, "ollama");
    assert_eq!(saved.selected_model, "qwen3-coder:30b");

    // Apply OnboardSaved event -> closes modal and switches active model labels
    st.apply_worker_event(WorkerEvent::OnboardSaved(Ok(OnboardSavedInfo {
        summary: "Onboarded ollama".into(),
        provider: saved.protocol.clone(),
        model: saved.selected_model.clone(),
        context_window: 65536,
        route_label: saved.name.clone(),
    })));
    assert_eq!(st.modal, OverlayModal::None);
    assert_eq!(st.model_label, "qwen3-coder:30b");
    assert!(home.join(".champ").join("providers.json").exists());

    if let Some(v) = prev_home {
        std::env::set_var("CHAMP_HOME", v);
    } else {
        std::env::remove_var("CHAMP_HOME");
    }
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn tui_onboarding_401_auth_env_ref_never_writes_plaintext_secret() {
    let _guard = champ_cli_rs::security::TEST_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let home = temp_dir("auth-home");
    let ws = temp_dir("auth-ws");
    let prev_home = std::env::var("CHAMP_HOME").ok();
    std::env::set_var("CHAMP_HOME", &home);
    let secret_val = "sk-super-secret-wave3-token-999";
    std::env::set_var("CHAMP_WAVE3_TEST_KEY", secret_val);

    let rt = tokio::runtime::Runtime::new().unwrap();
    let url = rt.block_on(spawn_mock_http_server(move |req| {
        if req.starts_with("GET /v1/models") {
            if req.contains("Bearer sk-super-secret-wave3-token-999") {
                (
                    200,
                    r#"{"data":[{"id":"gpt-4o-mini"},{"id":"text-embedding-3-small"}]}"#.into(),
                )
            } else {
                (401, r#"{"error":"unauthorized"}"#.into())
            }
        } else {
            (404, "{}".into())
        }
    }));

    let mut st = make_tui_state(&ws);
    let (tx, rx) = mpsc::channel::<WorkerCmd>();
    let abort = Arc::new(AtomicBool::new(false));

    // Step 1: Enter OpenAI-compatible URL with /v1
    if let OverlayModal::Onboarding(ref mut ob) = st.modal {
        ob.url_input = format!("{url}/v1");
        ob.url_cursor = ob.url_input.len();
    }
    st.handle_key(KeyEvent::from(KeyCode::Enter), &tx, &abort);
    let WorkerCmd::OnboardProbe { url: probe_url, .. } = rx.try_recv().unwrap() else {
        panic!("expected OnboardProbe");
    };
    let snap_401 = execute_onboard_probe(&probe_url, None, None).unwrap();
    assert!(snap_401.auth_required);
    assert!(snap_401.models.is_empty());

    // Modal transitions to Step 2: EnterAuth
    st.apply_worker_event(WorkerEvent::OnboardProbeResult(Ok(snap_401)));
    assert!(matches!(
        st.modal,
        OverlayModal::Onboarding(ref ob) if matches!(ob.step, OnboardingStep::EnterAuth { .. })
    ));

    // Typing a raw key masks it with •••• in render.rs
    st.handle_paste("raw-secret-123");
    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let masked = buffer_text(&term);
    assert!(!masked.contains("raw-secret-123"));
    assert!(masked.contains("••••"));

    // Clear and enter env:CHAMP_WAVE3_TEST_KEY (env refs stay readable)
    if let OverlayModal::Onboarding(ref mut ob) = st.modal {
        ob.auth_input = "env:CHAMP_WAVE3_TEST_KEY".into();
        ob.auth_cursor = ob.auth_input.len();
    }
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert!(buffer_text(&term).contains("env:CHAMP_WAVE3_TEST_KEY"));

    // Press Enter -> re-probes with env credential
    st.handle_key(KeyEvent::from(KeyCode::Enter), &tx, &abort);
    let WorkerCmd::OnboardProbe {
        url: u2,
        api_key: k2,
        api_key_env: e2,
    } = rx.try_recv().unwrap()
    else {
        panic!("expected OnboardProbe retry");
    };
    assert_eq!(e2.as_deref(), Some("CHAMP_WAVE3_TEST_KEY"));
    let snap_ok = execute_onboard_probe(&u2, k2.as_deref(), e2.as_deref()).unwrap();
    assert!(!snap_ok.auth_required);
    assert!(snap_ok.models.iter().any(|m| m.id == "gpt-4o-mini"));

    st.apply_worker_event(WorkerEvent::OnboardProbeResult(Ok(snap_ok)));
    // Select Auto Mode (row 0) and press Enter -> dispatches OnboardSave with env ref
    st.handle_key(KeyEvent::from(KeyCode::Enter), &tx, &abort);
    let WorkerCmd::OnboardSave {
        url,
        protocol,
        name,
        classified_models,
        selected,
        api_key,
        api_key_env,
    } = rx.try_recv().unwrap()
    else {
        panic!("expected OnboardSave");
    };
    assert_eq!(api_key_env.as_deref(), Some("CHAMP_WAVE3_TEST_KEY"));
    assert!(api_key.is_none());

    let saved = execute_onboard_save(
        &url,
        &protocol,
        &name,
        &classified_models,
        selected.as_deref(),
        api_key.as_deref(),
        api_key_env.as_deref(),
    )
    .unwrap();
    assert_eq!(saved.selected_model, "gpt-4o-mini");

    // Verify providers.json stores env ref and NEVER plaintext secret
    let raw_providers =
        std::fs::read_to_string(home.join(".champ").join("providers.json")).unwrap();
    assert!(
        raw_providers.contains("\"kind\": \"env\"") || raw_providers.contains("\"kind\":\"env\"")
    );
    assert!(raw_providers.contains("CHAMP_WAVE3_TEST_KEY"));
    assert!(!raw_providers.contains(secret_val));

    std::env::remove_var("CHAMP_WAVE3_TEST_KEY");
    if let Some(v) = prev_home {
        std::env::set_var("CHAMP_HOME", v);
    } else {
        std::env::remove_var("CHAMP_HOME");
    }
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn onboarding_modal_closes_on_outside_click_and_esc_in_all_steps() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    let ws = temp_dir("dismiss");
    let mut st = make_tui_state(&ws);
    let (tx, _rx) = mpsc::channel::<WorkerCmd>();
    let abort = Arc::new(AtomicBool::new(false));
    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();

    let click = |st: &mut TuiState, col: u16, row: u16| {
        st.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: col,
                row,
                modifiers: crossterm::event::KeyModifiers::NONE,
            },
            &tx,
            &abort,
        );
        st.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                column: col,
                row,
                modifiers: crossterm::event::KeyModifiers::NONE,
            },
            &tx,
            &abort,
        );
    };

    // Open onboarding modal and render so click_regions.modal_rect is populated
    st.modal = OverlayModal::Onboarding(TuiState::fresh_onboarding_state());
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let rect = st.click_regions.modal_rect.expect("modal_rect populated");

    // Clicking inside the modal keeps it open
    click(&mut st, rect.x + 2, rect.y + 2);
    assert!(matches!(st.modal, OverlayModal::Onboarding(_)));

    // Clicking outside the modal closes it
    click(&mut st, 0, 0);
    assert_eq!(st.modal, OverlayModal::None);

    // Esc in EnterAuth returns to URL step; second Esc closes the modal
    let mut ob = TuiState::fresh_onboarding_state();
    ob.step = OnboardingStep::EnterAuth {
        url: "http://staging-llm.example.com:8000".into(),
        protocol: "openai-compatible".into(),
        error: None,
    };
    st.modal = OverlayModal::Onboarding(ob);
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    assert!(buffer_text(&term).contains("Plain HTTP endpoint"));
    st.handle_key(KeyEvent::from(KeyCode::Esc), &tx, &abort);
    assert!(matches!(
        st.modal,
        OverlayModal::Onboarding(ref s) if matches!(s.step, OnboardingStep::EnterUrl)
    ));
    st.handle_key(KeyEvent::from(KeyCode::Esc), &tx, &abort);
    assert_eq!(st.modal, OverlayModal::None);

    // Clicking outside during Saving does NOT dismiss the modal
    let mut ob_saving = TuiState::fresh_onboarding_state();
    ob_saving.step = OnboardingStep::Saving;
    st.modal = OverlayModal::Onboarding(ob_saving);
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    click(&mut st, 0, 0);
    assert!(matches!(st.modal, OverlayModal::Onboarding(_)));

    let _ = std::fs::remove_dir_all(&ws);
}
