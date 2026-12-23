#![cfg(feature = "tui")]

//! Replays `test/fixtures/tui/worker-turn-v1.json` on Ratatui `TestBackend` (plan T.2).

use std::path::PathBuf;

use champ_cli_rs::agent::llm::LlmEndpoint;
use champ_cli_rs::agent::providers::{detect_capabilities, ProviderKind};
use champ_cli_rs::agent::AgentRuntimeContext;
use champ_cli_rs::tui::render::draw_ui;
use champ_cli_rs::tui::state::{TuiState, TuiTheme, WorkerEvent};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use serde::Deserialize;
use serde_json::Value;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../test/fixtures/tui/worker-turn-v1.json")
}

#[derive(Debug, Deserialize)]
struct RenderAssertions {
    width: u16,
    height: u16,
    contains: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct WorkerTurnFixture {
    id: String,
    worker: Vec<Value>,
    render_assertions: RenderAssertions,
}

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
    TuiState::new(ws, &ctx, TuiTheme::Dark)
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

#[tokio::test]
async fn replays_worker_turn_v1_fixture_on_ratatui() {
    let raw = std::fs::read_to_string(fixture_path()).expect("worker-turn-v1.json");
    let fx: WorkerTurnFixture = serde_json::from_str(&raw).expect("parse fixture");
    assert_eq!(fx.id, "worker-turn-v1");

    let ws = temp_ws("worker-turn-v1");
    let mut st = make_state(&ws).await;
    for ev in &fx.worker {
        st.apply_worker_event(worker_event_from_value(ev));
    }

    let mut term = Terminal::new(TestBackend::new(
        fx.render_assertions.width,
        fx.render_assertions.height,
    ))
    .unwrap();
    term.draw(|f| draw_ui(f, &mut st)).unwrap();
    let frame = buffer_text(&term);

    for needle in &fx.render_assertions.contains {
        assert!(
            frame.contains(needle),
            "expected frame to contain {needle:?}\n--- frame ---\n{frame}"
        );
    }

    let _ = std::fs::remove_dir_all(&ws);
}