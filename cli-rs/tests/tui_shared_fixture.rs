#![cfg(feature = "tui")]

//! Replays `test/fixtures/tui/worker-*.json` on Ratatui `TestBackend` (plan T.2 / T.3).

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use champ_cli_rs::agent::llm::LlmEndpoint;
use champ_cli_rs::agent::providers::{detect_capabilities, ProviderKind};
use champ_cli_rs::agent::tool_preview::{ApprovalRequest, ToolPreview};
use champ_cli_rs::agent::AgentRuntimeContext;
use champ_cli_rs::tui::render::draw_ui;
use champ_cli_rs::tui::state::{
    ModelChoiceInfo, OverlayModal, SessionRow, TuiState, TuiTheme, WorkerEvent,
};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use serde::Deserialize;
use serde_json::Value;

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../test/fixtures/tui")
}

#[derive(Debug, Deserialize)]
struct RenderAssertions {
    width: u16,
    height: u16,
    #[serde(default)]
    mode_label: Option<String>,
    contains: Vec<String>,
    /// Shorter needles for W-VERIFY terminal matrix (falls back to `contains`).
    #[serde(default)]
    matrix_contains: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct SessionRowFixture {
    id: String,
    label: String,
    messages: usize,
}

#[derive(Debug, Deserialize)]
struct ModelRowFixture {
    display: String,
    provider: String,
    model: String,
    detail_id: String,
    endpoint_name: String,
    base_url: String,
    #[serde(default)]
    capabilities: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct UiSetup {
    overlay: String,
    #[serde(default)]
    sessions_cursor: usize,
    #[serde(default)]
    sessions: Vec<SessionRowFixture>,
    #[serde(default)]
    models_cursor: usize,
    #[serde(default)]
    models: Vec<ModelRowFixture>,
}

#[derive(Debug, Deserialize)]
struct WorkerTurnFixture {
    id: String,
    worker: Vec<Value>,
    #[serde(default)]
    ui_setup: Option<UiSetup>,
    render_assertions: RenderAssertions,
}

/// W-VERIFY V.1 terminal size matrix (cols × rows).
const TERMINAL_MATRIX: &[(u16, u16)] = &[(60, 20), (80, 28), (100, 40), (140, 40)];

fn temp_ws(name: &str) -> PathBuf {
    let ws = std::env::temp_dir().join(format!("champ-tui-fixture-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&ws);
    std::fs::create_dir_all(&ws).unwrap();
    ws
}

async fn make_state(ws: &std::path::Path) -> TuiState {
    let ep = LlmEndpoint {
        id: "ep-fixture".into(),
        name: "Fixture".into(),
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

fn worker_event_from_value(v: &Value) -> WorkerEvent {
    let t = v["type"].as_str().unwrap_or("");
    match t {
        "delta" => WorkerEvent::Delta(v["text"].as_str().unwrap_or("").to_string()),
        "tool_start" => WorkerEvent::ToolStart {
            id: v["id"].as_str().unwrap_or("").to_string(),
            name: v["name"].as_str().unwrap_or("").to_string(),
            summary: v["summary"].as_str().unwrap_or("").to_string(),
            path: v.get("path").and_then(|p| p.as_str()).map(str::to_string),
        },
        "tool_result" => WorkerEvent::ToolResult {
            id: v["id"].as_str().unwrap_or("").to_string(),
            name: v["name"].as_str().unwrap_or("").to_string(),
            ok: v["ok"].as_bool().unwrap_or(false),
            summary: v["summary"].as_str().unwrap_or("").to_string(),
        },
        "approval_request" => {
            let args = v
                .get("args")
                .cloned()
                .unwrap_or_else(|| Value::Object(Default::default()));
            let preview: Option<ToolPreview> = v
                .get("preview")
                .and_then(|p| serde_json::from_value(p.clone()).ok());
            let policy = v["policy_reason"]
                .as_str()
                .unwrap_or("supervised policy requires confirmation");
            let (tx, _rx) = mpsc::channel();
            WorkerEvent::ApprovalRequest {
                request: ApprovalRequest::new(
                    v["tool_name"].as_str().unwrap_or("tool"),
                    &args,
                    policy,
                    preview,
                ),
                reply: tx,
            }
        }
        "turn_finished" => WorkerEvent::TurnFinished {
            ok: v["ok"].as_bool().unwrap_or(true),
            cancelled: v["cancelled"].as_bool().unwrap_or(false),
            message: v["message"].as_str().unwrap_or("").to_string(),
            provider: "ollama".into(),
            model: "llama3.2".into(),
            context_window: 128_000,
            tokens_est: 0,
            mode_label: "supervised".into(),
            route_label: String::new(),
        },
        other => panic!("unsupported fixture worker event type: {other}"),
    }
}

async fn state_from_fixture(fx: &WorkerTurnFixture, ws: &Path) -> TuiState {
    let mut st = make_state(ws).await;
    if let Some(ref mode) = fx.render_assertions.mode_label {
        st.mode_label = mode.clone();
    }
    for ev in &fx.worker {
        st.apply_worker_event(worker_event_from_value(ev));
    }
    if let Some(ref setup) = fx.ui_setup {
        apply_ui_setup(&mut st, setup);
    }
    st
}

fn frame_at_size(st: &mut TuiState, width: u16, height: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
    term.draw(|f| draw_ui(f, st)).unwrap();
    buffer_text(&term)
}

fn matrix_needles(fx: &WorkerTurnFixture) -> &[String] {
    if fx.render_assertions.matrix_contains.is_empty() {
        &fx.render_assertions.contains
    } else {
        &fx.render_assertions.matrix_contains
    }
}

async fn replay_fixture_file(path: &Path) {
    let raw = std::fs::read_to_string(path).expect("read fixture");
    let fx: WorkerTurnFixture = serde_json::from_str(&raw).expect("parse fixture");

    let ws = temp_ws(&fx.id);
    let mut st = state_from_fixture(&fx, &ws).await;
    let frame = frame_at_size(
        &mut st,
        fx.render_assertions.width,
        fx.render_assertions.height,
    );

    for needle in &fx.render_assertions.contains {
        assert!(
            frame.contains(needle),
            "fixture {}: expected frame to contain {needle:?}\n--- frame ---\n{frame}",
            fx.id
        );
    }

    let _ = std::fs::remove_dir_all(&ws);
}

fn apply_ui_setup(st: &mut TuiState, setup: &UiSetup) {
    match setup.overlay.as_str() {
        "sessions" => {
            let sessions_dir = st.workspace.join(".champ").join("sessions");
            st.available_sessions = setup
                .sessions
                .iter()
                .map(|r| SessionRow {
                    id: r.id.clone(),
                    label: r.label.clone(),
                    created_at: None,
                    last_activity_at: 0,
                    model: None,
                    messages: r.messages,
                    checkpoints: 0,
                    preview: None,
                    stale: false,
                    path: sessions_dir.join(format!("{}.jsonl", r.id)),
                })
                .collect();
            st.modal = OverlayModal::Sessions {
                cursor: setup.sessions_cursor,
            };
        }
        "models" => {
            st.model_infos = setup
                .models
                .iter()
                .map(|r| ModelChoiceInfo {
                    display: r.display.clone(),
                    provider: r.provider.clone(),
                    model: r.model.clone(),
                    detail_id: r.detail_id.clone(),
                    endpoint_name: r.endpoint_name.clone(),
                    base_url: r.base_url.clone(),
                    capabilities: r.capabilities.clone(),
                })
                .collect();
            st.modal = OverlayModal::ModelPicker {
                cursor: setup.models_cursor,
                filter: String::new(),
            };
        }
        other => panic!("unsupported ui_setup.overlay: {other}"),
    }
}

#[test]
fn tool_family_labels_match_shared_fixture() {
    let raw = std::fs::read_to_string(fixtures_dir().join("tool-family-labels-v1.json"))
        .expect("tool-family-labels-v1.json");
    let v: serde_json::Value = serde_json::from_str(&raw).expect("parse");
    for row in v["tools"].as_array().expect("tools array") {
        let name = row["name"].as_str().expect("name");
        let expected = row["ratatuiFamily"].as_str().expect("ratatuiFamily");
        use champ_cli_rs::tui::tool_cards::{family_label, tool_family};
        let family = tool_family(name);
        assert_eq!(family_label(family), expected, "tool {name}");
    }
}

#[tokio::test]
async fn replays_all_worker_fixtures_on_ratatui() {
    let dir = fixtures_dir();
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .expect("fixtures dir")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name())
        .filter(|n| {
            n.to_string_lossy().starts_with("worker-") && n.to_string_lossy().ends_with(".json")
        })
        .collect();
    names.sort();
    assert!(names.len() >= 4, "expected worker-*.json fixtures");
    for name in names {
        replay_fixture_file(&dir.join(name)).await;
    }
}

#[tokio::test]
async fn all_worker_fixtures_survive_wverify_terminal_matrix() {
    let dir = fixtures_dir();
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .expect("fixtures dir")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name())
        .filter(|n| {
            n.to_string_lossy().starts_with("worker-") && n.to_string_lossy().ends_with(".json")
        })
        .collect();
    names.sort();
    assert!(names.len() >= 5, "expected worker-*.json fixtures");

    for name in names {
        let path = dir.join(&name);
        let raw = std::fs::read_to_string(&path).expect("read fixture");
        let fx: WorkerTurnFixture = serde_json::from_str(&raw).expect("parse fixture");
        let needles = matrix_needles(&fx);
        let ws = temp_ws(&format!("matrix-{}", fx.id));
        let mut st = state_from_fixture(&fx, &ws).await;
        for &(w, h) in TERMINAL_MATRIX {
            let frame = frame_at_size(&mut st, w, h);
            for needle in needles {
                assert!(
                    frame.contains(needle),
                    "fixture {} @ {w}x{h}: expected {needle:?}\n{frame}",
                    fx.id
                );
            }
        }
        let _ = std::fs::remove_dir_all(&ws);
    }
}
