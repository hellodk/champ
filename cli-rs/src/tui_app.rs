//! Native Ratatui interactive TUI and line REPL facade.

use std::path::Path;

use crate::args::{Flags, Mode};

pub use crate::tui::render::draw_ui;
pub use crate::tui::state::{
    is_always_allow_approval_input, ModelChoiceInfo, OverlayModal, PendingApprovalState,
    PendingQuestionState, SessionRow, TranscriptItem, TranscriptKind, TuiState, TuiTheme,
    WorkerCmd, WorkerEvent,
};
pub use crate::tui::worker::{run_repl_sync, run_tui_sync};

pub fn rust_tui_enabled() -> bool {
    true
}

pub async fn run_interactive(workspace: &Path, flags: &Flags) -> i32 {
    let ws = workspace.to_path_buf();
    let fl = flags.clone();
    if matches!(fl.mode, Some(Mode::Repl)) {
        return tokio::task::spawn_blocking(move || run_repl_sync(&ws, &fl))
            .await
            .unwrap_or(1);
    }
    if !rust_tui_enabled() {
        return 1;
    }
    tokio::task::spawn_blocking(move || run_tui_sync(&ws, &fl))
        .await
        .unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc};

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;

    use super::*;
    use crate::agent::providers::{detect_capabilities, ProviderKind};
    use crate::agent::tool_preview::ApprovalRequest;
    use crate::agent::AgentRuntimeContext;

    #[test]
    fn rust_tui_is_always_enabled() {
        assert!(rust_tui_enabled());
    }

    #[tokio::test]
    async fn tui_state_handles_input_modals_and_slash_commands() {
        let ws = std::env::temp_dir().join(format!("champ-tui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let ep = crate::agent::llm::LlmEndpoint {
            id: "ep".into(),
            name: "Ollama".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:11434".into(),
            model: "llama3.2".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
        };
        let ctx = AgentRuntimeContext::new(&ws, ep, false, false).await;
        let mut st = TuiState::new(&ws, &ctx, TuiTheme::Dark);
        let (tx, rx) = mpsc::channel();
        let abort = Arc::new(AtomicBool::new(false));

        st.submit_text("/model", &tx, &abort);
        assert!(matches!(st.modal, OverlayModal::ModelPicker { .. }));
        assert!(matches!(
            rx.try_recv().unwrap(),
            WorkerCmd::ProbeAllEndpoints
        ));
        st.handle_key(KeyEvent::from(KeyCode::Esc), &tx, &abort);
        assert_eq!(st.modal, OverlayModal::None);

        st.submit_text("hello champ", &tx, &abort);
        assert!(st.busy);
        assert!(matches!(rx.try_recv().unwrap(), WorkerCmd::Prompt(p) if p == "hello champ"));

        st.apply_worker_event(WorkerEvent::Delta("Hi ".into()));
        st.apply_worker_event(WorkerEvent::Delta("there!".into()));
        assert_eq!(st.streaming_buf, "Hi there!");

        st.apply_worker_event(WorkerEvent::TurnFinished {
            ok: true,
            cancelled: false,
            message: "Hi there!".into(),
            provider: "ollama".into(),
            model: "qwen2.5".into(),
            context_window: 128_000,
            tokens_est: 120,
            mode_label: "supervised".into(),
            route_label: "coding · ollama/qwen2.5".into(),
        });
        assert!(!st.busy);
        assert_eq!(st.model_label, "qwen2.5");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn tui_supports_session_allow_skills_files_plan_and_responsive_breakpoints() {
        use ratatui::backend::TestBackend;

        let ws = std::env::temp_dir().join(format!("champ-tui-ux-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(ws.join(".champ/skills")).unwrap();
        std::fs::write(
            ws.join(".champ/skills/deploy.md"),
            "---\nname: deploy\ndescription: Deploy workflow\n---\nRun checks.",
        )
        .unwrap();
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::write(ws.join("src/auth_token.rs"), "pub fn ok() {}\n").unwrap();

        let ep = crate::agent::llm::LlmEndpoint {
            id: "internal-ep-999".into(),
            name: "Ollama".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:11434".into(),
            model: "very-long-qwen2.5-coder-32b-instruct-model-name".into(),
            api_key: None,
            capabilities: detect_capabilities(
                ProviderKind::Ollama,
                "very-long-qwen2.5-coder-32b-instruct-model-name",
                None,
            ),
        };
        let ctx = AgentRuntimeContext::new(&ws, ep, false, false).await;
        let mut st = {
            let _guard = crate::security::TEST_ENV_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let prev_trust = std::env::var("CHAMP_TRUST_WORKSPACE").ok();
            std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
            let st = TuiState::new(&ws, &ctx, TuiTheme::Dark);
            if let Some(v) = prev_trust {
                std::env::set_var("CHAMP_TRUST_WORKSPACE", v);
            } else {
                std::env::remove_var("CHAMP_TRUST_WORKSPACE");
            }
            st
        };
        let (tx, rx) = mpsc::channel();
        let abort = Arc::new(AtomicBool::new(false));

        assert!(st
            .list_slash_commands("/depl")
            .iter()
            .any(|(c, _)| c == "/deploy"));
        st.input = "/depl".into();
        st.cursor_pos = st.input.len();
        assert!(st.apply_selected_autocomplete());
        assert_eq!(st.input, "/deploy ");

        let at_hits = st.list_at_suggestions("@auth_tok");
        assert!(at_hits.iter().any(|s| s == "@src/auth_token.rs"));

        let (rtx, rrx) = mpsc::channel();
        st.apply_worker_event(WorkerEvent::ApprovalRequest {
            request: ApprovalRequest::new(
                "write_file",
                &serde_json::json!({"path": "x"}),
                "supervised profile",
                None,
            ),
            reply: rtx,
        });
        assert!(is_always_allow_approval_input(KeyEvent::from(
            KeyCode::Char('a')
        )));
        st.handle_key(KeyEvent::from(KeyCode::Char('a')), &tx, &abort);
        assert!(rrx.recv().unwrap());
        assert!(st.session_allowed_tools.contains("write_file"));
        assert!(
            matches!(rx.try_recv().unwrap(), WorkerCmd::Slash(s) if s == "/allow-session write_file")
        );

        st.apply_worker_event(WorkerEvent::PlanUpdate(vec![
            crate::agent::tools::TodoItem {
                id: "1".into(),
                content: "Migrate workspace rail".into(),
                status: "completed".into(),
            },
        ]));
        st.apply_worker_event(WorkerEvent::ToolStart {
            id: "t1".into(),
            name: "edit_file".into(),
            summary: r#"{"path":"src/auth_token.rs"}"#.into(),
            path: Some("src/auth_token.rs".into()),
        });
        assert!(
            st.changed_files.is_empty(),
            "changed_files updates only after ok ToolResult"
        );
        st.apply_worker_event(WorkerEvent::ToolResult {
            id: "t1".into(),
            name: "edit_file".into(),
            ok: true,
            summary: "edited src/auth_token.rs".into(),
        });
        assert_eq!(st.plan_items.len(), 1);
        assert_eq!(st.plan_items[0].content, "Migrate workspace rail");
        assert_eq!(st.changed_files, vec!["src/auth_token.rs".to_string()]);

        let buffer_text = |term: &Terminal<TestBackend>| -> String {
            let buf = term.backend().buffer();
            let mut s = String::new();
            for y in 0..buf.area.height {
                for x in 0..buf.area.width {
                    s.push_str(buf[(x, y)].symbol());
                }
                s.push('\n');
            }
            s
        };

        st.changed_files.clear();
        st.plan_items.clear();
        for (w, h) in [
            (60u16, 20u16),
            (80, 24),
            (80, 16),
            (100, 30),
            (120, 35),
            (140, 35),
        ] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| draw_ui(f, &mut st)).unwrap();
            let text = buffer_text(&term);
            if w >= 100 {
                assert!(
                    text.contains("CONTEXT"),
                    "wide terminal should show context rail by default at {w}x{h}"
                );
            } else {
                assert!(
                    !text.contains("CONTEXT"),
                    "narrow terminal should hide context rail at {w}x{h}"
                );
            }
            assert!(!text.contains(" CHAMP "));
            assert!(!text.contains("internal-ep-999"));
        }
        st.changed_files.push("src/adaptive.rs".into());
        let mut term_rail = Terminal::new(TestBackend::new(120, 36)).unwrap();
        term_rail.draw(|f| draw_ui(f, &mut st)).unwrap();
        assert!(
            buffer_text(&term_rail).contains("CONTEXT"),
            "rail auto-surfaces when diffs are non-empty at >=100 cols"
        );

        st.modal = OverlayModal::ModelPicker {
            cursor: 0,
            filter: String::new(),
        };
        let mut term_mp = Terminal::new(TestBackend::new(100, 30)).unwrap();
        term_mp.draw(|f| draw_ui(f, &mut st)).unwrap();
        let shown = buffer_text(&term_mp);
        assert!(shown.contains("Local Ollama"), "shown={shown}");
        assert!(
            shown.contains("* very-long-qwen2.5-coder-32b"),
            "shown={shown}"
        );
        assert!(
            !shown.contains("internal-ep-999"),
            "raw endpoint ID should be hidden by default"
        );
        // Typing into ModelPicker filters by endpoint/model/provider
        st.handle_key(KeyEvent::from(KeyCode::Char('z')), &tx, &abort);
        st.handle_key(KeyEvent::from(KeyCode::Char('z')), &tx, &abort);
        term_mp.draw(|f| draw_ui(f, &mut st)).unwrap();
        let empty_filter = buffer_text(&term_mp);
        assert!(empty_filter.contains("no models match filter"));
        st.handle_key(KeyEvent::from(KeyCode::Backspace), &tx, &abort);
        st.handle_key(KeyEvent::from(KeyCode::Backspace), &tx, &abort);
        st.handle_key(KeyEvent::from(KeyCode::Tab), &tx, &abort);
        term_mp.draw(|f| draw_ui(f, &mut st)).unwrap();
        let restored = buffer_text(&term_mp);
        assert!(
            restored.contains("[id:internal-ep-999]"),
            "restored={restored}"
        );

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn tui_worker_cancellation_stress_handles_ctrl_c_during_streaming_and_approval() {
        let ws = std::env::temp_dir().join(format!("champ-tui-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let ep = crate::agent::llm::LlmEndpoint {
            id: "ep".into(),
            name: "Ollama".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:11434".into(),
            model: "llama3.2".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
        };
        let ctx = AgentRuntimeContext::new(&ws, ep, false, false).await;
        let mut st = TuiState::new(&ws, &ctx, TuiTheme::Dark);
        let (tx, _rx) = mpsc::channel();
        let abort = Arc::new(AtomicBool::new(false));
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);

        for cycle in 0..10 {
            abort.store(false, Ordering::SeqCst);
            st.submit_text(&format!("prompt {cycle}"), &tx, &abort);
            st.apply_worker_event(WorkerEvent::Delta("streaming token ".into()));
            assert!(st.busy);
            st.handle_key(ctrl_c, &tx, &abort);
            assert!(abort.load(Ordering::SeqCst));
            st.apply_worker_event(WorkerEvent::TurnFinished {
                ok: false,
                cancelled: true,
                message: "Turn cancelled.".into(),
                provider: "ollama".into(),
                model: "llama3.2".into(),
                context_window: 128_000,
                tokens_est: 100,
                mode_label: "supervised".into(),
                route_label: String::new(),
            });
            assert!(!st.busy);
            assert!(
                st.transcript
                    .iter()
                    .any(|t| t.kind == TranscriptKind::System && t.text == "Turn cancelled."),
                "cancelled message must be preserved even after streamed deltas"
            );
        }

        abort.store(false, Ordering::SeqCst);
        st.submit_text("needs tool", &tx, &abort);
        let (rtx, rrx) = mpsc::channel();
        st.apply_worker_event(WorkerEvent::ApprovalRequest {
            request: ApprovalRequest::new(
                "run_terminal_cmd",
                &serde_json::json!({"command": "echo hi"}),
                "shell policy",
                None,
            ),
            reply: rtx,
        });
        st.handle_key(ctrl_c, &tx, &abort);
        assert!(!rrx.recv().unwrap());
        assert!(abort.load(Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn no_color_suppresses_colors_across_entire_tui_frame() {
        use ratatui::style::Color;

        let _env_guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        struct EnvRestore(Option<std::ffi::OsString>);
        impl Drop for EnvRestore {
            fn drop(&mut self) {
                if let Some(ref v) = self.0 {
                    std::env::set_var("NO_COLOR", v);
                } else {
                    std::env::remove_var("NO_COLOR");
                }
            }
        }
        let _nc = EnvRestore(std::env::var_os("NO_COLOR"));
        std::env::set_var("NO_COLOR", "1");

        let ws = std::env::temp_dir().join(format!("champ-tui-nocolor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let ep = crate::agent::llm::LlmEndpoint {
            id: "ep".into(),
            name: "Ollama".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:11434".into(),
            model: "llama3.2".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
        };
        let ctx = AgentRuntimeContext::new(&ws, ep, false, false).await;
        let mut st = TuiState::new(&ws, &ctx, TuiTheme::Dark);
        st.changed_files.push("src/lib.rs".into());
        st.copy_toast = Some(("Copied".into(), st.tick));

        let mut term = Terminal::new(ratatui::backend::TestBackend::new(120, 36)).unwrap();
        term.draw(|f| draw_ui(f, &mut st)).unwrap();
        for cell in &term.backend().buffer().content {
            assert_eq!(cell.fg, Color::Reset, "fg color leaked under NO_COLOR");
            assert_eq!(cell.bg, Color::Reset, "bg color leaked under NO_COLOR");
        }

        // Also verify blocking overlays/modals strip all colors.
        st.show_keybindings = true;
        term.draw(|f| draw_ui(f, &mut st)).unwrap();
        for cell in &term.backend().buffer().content {
            assert_eq!(
                cell.fg,
                Color::Reset,
                "modal fg color leaked under NO_COLOR"
            );
            assert_eq!(
                cell.bg,
                Color::Reset,
                "modal bg color leaked under NO_COLOR"
            );
        }

        assert_eq!(
            crate::tui::theme::ThemeTokens::for_theme(TuiTheme::Dark),
            crate::tui::theme::ThemeTokens::monochrome()
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn onboarding_url_and_auth_support_arrow_key_cursor_editing_and_paste() {
        use crate::tui::state::OnboardingStep;

        let ws = std::env::temp_dir().join(format!("champ-tui-ob-cursor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let ep = crate::agent::llm::LlmEndpoint {
            id: "ep".into(),
            name: "Ollama".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:11434".into(),
            model: "llama3.2".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
        };
        let ctx = AgentRuntimeContext::new(&ws, ep, false, false).await;
        let mut st = TuiState::new(&ws, &ctx, TuiTheme::Dark);
        let (tx, _rx) = mpsc::channel();
        let abort = Arc::new(AtomicBool::new(false));

        // Start with "http://127.0.0.1:11434" (cursor at end = 22)
        st.modal = OverlayModal::Onboarding(TuiState::fresh_onboarding_state());

        // Move left 7 chars to land right after '1' in "127.0.0.1" (before ":11434" -> 6 chars + 1 = 7)
        for _ in 0..6 {
            st.handle_key(KeyEvent::from(KeyCode::Left), &tx, &abort);
        }
        // Backspace '1' and type '2' -> "http://127.0.0.2:11434"
        st.handle_key(KeyEvent::from(KeyCode::Backspace), &tx, &abort);
        st.handle_key(KeyEvent::from(KeyCode::Char('2')), &tx, &abort);
        if let OverlayModal::Onboarding(ref ob) = st.modal {
            assert_eq!(ob.url_input, "http://127.0.0.2:11434");
        } else {
            panic!("expected onboarding modal");
        }

        // Home + Delete removes 'h', then paste "h" restores it
        st.handle_key(KeyEvent::from(KeyCode::Home), &tx, &abort);
        st.handle_key(KeyEvent::from(KeyCode::Delete), &tx, &abort);
        if let OverlayModal::Onboarding(ref ob) = st.modal {
            assert_eq!(ob.url_input, "ttp://127.0.0.2:11434");
            assert_eq!(ob.url_cursor, 0);
        }
        st.handle_paste("h");
        st.handle_key(KeyEvent::from(KeyCode::End), &tx, &abort);
        if let OverlayModal::Onboarding(ref ob) = st.modal {
            assert_eq!(ob.url_input, "http://127.0.0.2:11434");
            assert_eq!(ob.url_cursor, ob.url_input.len());
        }

        // Verify EnterAuth cursor editing too
        let mut ob = TuiState::fresh_onboarding_state();
        ob.step = OnboardingStep::EnterAuth {
            url: "https://api.openai.com/v1".into(),
            protocol: "openai-compatible".into(),
            error: None,
        };
        st.modal = OverlayModal::Onboarding(ob);
        st.handle_paste("env:OPENAI_KY");
        st.handle_key(KeyEvent::from(KeyCode::Left), &tx, &abort);
        st.handle_key(KeyEvent::from(KeyCode::Char('E')), &tx, &abort);
        if let OverlayModal::Onboarding(ref ob) = st.modal {
            assert_eq!(ob.auth_input, "env:OPENAI_KEY");
        } else {
            panic!("expected onboarding modal");
        }

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn esc_closes_all_modals_and_onboarding_steps() {
        use crate::tui::state::{EndpointModalMode, OnboardingStep};

        let ws = std::env::temp_dir().join(format!("champ-tui-esc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let ep = crate::agent::llm::LlmEndpoint {
            id: "ep".into(),
            name: "Ollama".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:11434".into(),
            model: "llama3.2".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
        };
        let ctx = AgentRuntimeContext::new(&ws, ep, false, false).await;
        let mut st = TuiState::new(&ws, &ctx, TuiTheme::Dark);
        let (tx, _rx) = mpsc::channel();
        let abort = Arc::new(AtomicBool::new(false));
        let esc = KeyEvent::from(KeyCode::Esc);

        // Onboarding: EnterUrl -> Esc closes
        st.modal = OverlayModal::Onboarding(TuiState::fresh_onboarding_state());
        st.handle_key(esc, &tx, &abort);
        assert_eq!(
            st.modal,
            OverlayModal::None,
            "Esc must close Onboarding EnterUrl"
        );

        // Onboarding: Probing -> Esc closes
        let mut ob = TuiState::fresh_onboarding_state();
        ob.step = OnboardingStep::Probing {
            url: "http://127.0.0.1:11434".into(),
        };
        st.modal = OverlayModal::Onboarding(ob);
        st.handle_key(esc, &tx, &abort);
        assert_eq!(
            st.modal,
            OverlayModal::None,
            "Esc must close Onboarding Probing"
        );

        // Onboarding: SelectModel -> Esc closes
        let mut ob = TuiState::fresh_onboarding_state();
        ob.step = OnboardingStep::SelectModel {
            url: "http://127.0.0.1:11434".into(),
            protocol: "ollama".into(),
            endpoint_name: "Ollama".into(),
            models: Vec::new(),
            classified_models: Vec::new(),
            cursor: 0,
        };
        st.modal = OverlayModal::Onboarding(ob);
        st.handle_key(esc, &tx, &abort);
        assert_eq!(
            st.modal,
            OverlayModal::None,
            "Esc must close Onboarding SelectModel"
        );

        // Onboarding: Saving -> Esc closes
        let mut ob = TuiState::fresh_onboarding_state();
        ob.step = OnboardingStep::Saving;
        st.modal = OverlayModal::Onboarding(ob);
        st.handle_key(esc, &tx, &abort);
        assert_eq!(
            st.modal,
            OverlayModal::None,
            "Esc must close Onboarding Saving"
        );

        // Onboarding: EnterAuth -> first Esc goes back to EnterUrl, second Esc closes
        let mut ob = TuiState::fresh_onboarding_state();
        ob.step = OnboardingStep::EnterAuth {
            url: "https://api.openai.com/v1".into(),
            protocol: "openai-compatible".into(),
            error: None,
        };
        st.modal = OverlayModal::Onboarding(ob);
        st.handle_key(esc, &tx, &abort);
        assert!(
            matches!(
                st.modal,
                OverlayModal::Onboarding(ref s) if matches!(s.step, OnboardingStep::EnterUrl)
            ),
            "Esc in EnterAuth should return to EnterUrl"
        );
        st.handle_key(esc, &tx, &abort);
        assert_eq!(
            st.modal,
            OverlayModal::None,
            "Second Esc should close Onboarding"
        );

        // All single-step OverlayModal variants
        let single_step_modals = vec![
            OverlayModal::ModelPicker {
                cursor: 0,
                filter: String::new(),
            },
            OverlayModal::ActionPalette {
                cursor: 0,
                filter: String::new(),
            },
            OverlayModal::Endpoints(Box::new(EndpointModalMode::List { cursor: 0 })),
            OverlayModal::Settings { cursor: 0 },
            OverlayModal::Sessions { cursor: 0 },
            OverlayModal::Jobs { cursor: 0 },
            OverlayModal::Doctor,
            OverlayModal::Audit,
            OverlayModal::Logs,
            OverlayModal::Policy,
            OverlayModal::RoutingExplain,
            OverlayModal::Integrations,
            OverlayModal::Plan,
            OverlayModal::Details,
            OverlayModal::KeybindingsHelp,
        ];
        for modal in single_step_modals {
            st.modal = modal.clone();
            st.handle_key(esc, &tx, &abort);
            assert_eq!(st.modal, OverlayModal::None, "Esc must close {modal:?}");
        }

        // KeybindingsHelp + show_keybindings together
        st.show_keybindings = true;
        st.modal = OverlayModal::KeybindingsHelp;
        st.handle_key(esc, &tx, &abort);
        assert!(!st.show_keybindings);
        assert_eq!(st.modal, OverlayModal::None);

        // KeybindingsHelp closed via '?'
        st.modal = OverlayModal::KeybindingsHelp;
        st.handle_key(KeyEvent::from(KeyCode::Char('?')), &tx, &abort);
        assert_eq!(st.modal, OverlayModal::None);

        // Typing '?' in an empty composer inserts '?' instead of opening help (use /help)
        st.input.clear();
        st.show_keybindings = false;
        st.handle_key(KeyEvent::from(KeyCode::Char('?')), &tx, &abort);
        assert!(!st.show_keybindings);
        assert_eq!(st.input, "?");

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn mid_conversation_model_switch_queues_while_busy_and_applies_before_next_prompt() {
        use std::sync::{Arc, Mutex};

        let ws = std::env::temp_dir().join(format!(
            "champ-tui-model-switch-busy-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let ep = crate::agent::llm::LlmEndpoint {
            id: "ep_local".into(),
            name: "Local Ollama".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:11434".into(),
            model: "llama3.2".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
        };
        let ctx = AgentRuntimeContext::new(&ws, ep, false, false).await;
        let mut st = TuiState::new(&ws, &ctx, TuiTheme::Dark);
        let live_slot: crate::tui::state::SharedPendingModelSwitch = Arc::new(Mutex::new(None));
        st.live_model_switch = Some(Arc::clone(&live_slot));
        st.model_infos = vec![
            ModelChoiceInfo {
                display: "ollama · llama3.2".into(),
                provider: "ollama".into(),
                model: "llama3.2".into(),
                detail_id: "ep_local".into(),
                endpoint_name: "Local Ollama".into(),
                base_url: "http://127.0.0.1:11434".into(),
                capabilities: vec!["tools".into()],
            },
            ModelChoiceInfo {
                display: "anthropic · claude-3-7-sonnet-latest".into(),
                provider: "anthropic".into(),
                model: "claude-3-7-sonnet-latest".into(),
                detail_id: "ep_anth".into(),
                endpoint_name: "Anthropic".into(),
                base_url: "https://api.anthropic.com".into(),
                capabilities: vec!["tools".into()],
            },
        ];

        let (tx, rx) = mpsc::channel();
        let abort = Arc::new(AtomicBool::new(false));

        // 1. Start an active turn.
        st.submit_text("explain architecture", &tx, &abort);
        assert!(st.busy);
        assert!(matches!(rx.try_recv().unwrap(), WorkerCmd::Prompt(_)));

        // 2. Switch model via ModelPicker while busy — must NOT block or corrupt active_endpoint_id.
        st.modal = OverlayModal::ModelPicker {
            cursor: 1,
            filter: String::new(),
        };
        st.handle_key(KeyEvent::from(KeyCode::Enter), &tx, &abort);
        assert_eq!(st.modal, OverlayModal::None);
        assert_eq!(
            st.active_endpoint_id, "ep_local",
            "must not overwrite active_endpoint_id before worker confirms switch"
        );
        assert!(
            !st.transcript
                .iter()
                .any(|item| item.text.contains("Cannot switch model")),
            "must queue instead of rejecting mid-turn switch"
        );
        assert_eq!(
            st.pending_model_switch.as_ref().map(|(_, t)| t.as_str()),
            Some("ep_anth/claude-3-7-sonnet-latest")
        );
        assert_eq!(
            live_slot
                .lock()
                .unwrap()
                .as_ref()
                .map(|(_, t)| t.as_str()),
            Some("ep_anth/claude-3-7-sonnet-latest")
        );

        // 3. Switching again via `/model <target>` while still busy updates to the latest target.
        st.submit_text("/model openai/gpt-4o", &tx, &abort);
        assert_eq!(
            st.pending_model_switch.as_ref().map(|(_, t)| t.as_str()),
            Some("openai/gpt-4o")
        );
        assert!(
            !st.transcript
                .iter()
                .any(|item| item.text.contains("Cannot run /model")),
            "direct /model <arg> must queue instead of blocking while busy"
        );

        // 4. Queue a follow-up prompt while busy.
        st.submit_text("follow up question", &tx, &abort);
        assert_eq!(st.queued_prompts.len(), 1);
        assert!(rx.try_recv().is_err(), "nothing sent while turn is still busy");

        // 5. Turn finishes -> dispatch_queued_if_ready sends /model BEFORE the queued prompt!
        st.apply_worker_event(WorkerEvent::TurnFinished {
            ok: true,
            cancelled: false,
            message: "done".into(),
            provider: "ollama".into(),
            model: "llama3.2".into(),
            context_window: 128_000,
            tokens_est: 200,
            mode_label: "supervised".into(),
            route_label: String::new(),
        });
        assert!(st.dispatch_queued_if_ready(&tx, &abort));
        assert!(
            matches!(rx.try_recv().unwrap(), WorkerCmd::Slash(s) if s == "/model openai/gpt-4o"),
            "queued model switch must be dispatched before queued prompt"
        );
        assert!(
            matches!(rx.try_recv().unwrap(), WorkerCmd::Prompt(p) if p == "follow up question"),
            "queued prompt must follow model switch"
        );

        // 6. If worker already applied the switch mid-turn and sent ModelSwitchAck, do not re-send.
        st.submit_text("/model ep_anth/claude-3-7-sonnet-latest", &tx, &abort);
        let seq = st.pending_model_switch.as_ref().unwrap().0;
        st.apply_worker_event(WorkerEvent::ModelSwitchAck { seq });
        assert!(st.pending_model_switch.is_none());
        st.apply_worker_event(WorkerEvent::TurnFinished {
            ok: true,
            cancelled: false,
            message: "done 2".into(),
            provider: "anthropic".into(),
            model: "claude-3-7-sonnet-latest".into(),
            context_window: 200_000,
            tokens_est: 300,
            mode_label: "supervised".into(),
            route_label: String::new(),
        });
        assert!(!st.dispatch_queued_if_ready(&tx, &abort));
        assert!(rx.try_recv().is_err());

        // 7. Cancelling an active turn with Ctrl+C still applies a queued model switch!
        st.submit_text("slow prompt", &tx, &abort);
        assert!(matches!(rx.try_recv().unwrap(), WorkerCmd::Prompt(_)));
        st.submit_text("/model ep_anth/claude-3-7-sonnet-latest", &tx, &abort);
        st.handle_key(
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            &tx,
            &abort,
        );
        st.apply_worker_event(WorkerEvent::TurnFinished {
            ok: false,
            cancelled: true,
            message: "Turn cancelled.".into(),
            provider: "ollama".into(),
            model: "llama3.2".into(),
            context_window: 128_000,
            tokens_est: 300,
            mode_label: "supervised".into(),
            route_label: String::new(),
        });
        assert!(st.dispatch_queued_if_ready(&tx, &abort));
        assert!(
            matches!(rx.try_recv().unwrap(), WorkerCmd::Slash(s) if s == "/model ep_anth/claude-3-7-sonnet-latest")
        );

        let _ = std::fs::remove_dir_all(&ws);
    }
}
