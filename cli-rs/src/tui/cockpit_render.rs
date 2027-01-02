//! v8 Adaptive Cockpit layout helpers (composer-top, context rail, transcript cards).

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;
use std::sync::Arc;

use super::render::wrapped_line_count;
use super::state::{
    format_lsp_cockpit_badge, format_lsp_rail_diag_label, job_rows, sanitize_lsp_diagnostic_text,
    tail_chars, truncate_chars, ActiveInspector, LspDiagnosticSeverity, LspDiagnosticsStatus,
    OverlayModal, TranscriptKind, TuiState, MAX_LSP_DIAGNOSTICS_RENDERED,
    MAX_LSP_DIAGNOSTIC_MSG_CHARS, MAX_LSP_INSPECTOR_BYTES,
};

fn visible_item_range(
    starts: &[usize],
    heights: &[usize],
    scroll_top: usize,
    viewport_height: usize,
    overscan: usize,
) -> std::ops::Range<usize> {
    if starts.is_empty() || viewport_height == 0 {
        return 0..0;
    }
    let first_visible = starts
        .partition_point(|&start| start <= scroll_top)
        .saturating_sub(1);
    let viewport_end = scroll_top.saturating_add(viewport_height);
    let last_visible_exclusive = starts.partition_point(|&start| start < viewport_end);
    let start = first_visible.saturating_sub(overscan);
    let end = last_visible_exclusive
        .saturating_add(overscan)
        .min(heights.len());
    start..end.max(start).min(heights.len())
}

pub fn format_terminal_title() -> String {
    format!("Champ v{}", crate::version_string())
}

#[cfg(test)]
mod transcript_virtualization_tests {
    use super::visible_item_range;

    #[test]
    fn visible_item_window_is_bounded_and_includes_overscan() {
        let starts = (0..20_000).map(|idx| idx * 3).collect::<Vec<_>>();
        let heights = vec![3; starts.len()];
        let range = visible_item_range(&starts, &heights, 30_000, 20, 2);
        assert_eq!(range, 9_998..10_009);
        assert!(range.len() <= 20 + 2 * 2 + 1);
    }

    #[tokio::test]
    async fn streaming_deltas_reuse_prefix_cache_and_theme_toggle_rebuilds() {
        use super::compute_transcript_layout;
        use crate::agent::providers::{detect_capabilities, ProviderKind};
        use crate::tui::state::{TranscriptKind, TuiState, TuiTheme, WorkerEvent};
        use std::sync::Arc;

        let workspace =
            std::env::temp_dir().join(format!("champ-cache-test-{}", std::process::id()));
        let endpoint = crate::agent::llm::LlmEndpoint {
            id: "cache-test".into(),
            name: "cache-test".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:9".into(),
            model: "test".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "test", None),
        };
        let ctx = crate::agent::AgentRuntimeContext::new(&workspace, endpoint, false, false).await;
        let mut state = TuiState::new(&workspace, &ctx, TuiTheme::Dark);
        for i in 0..500 {
            state.push_item(TranscriptKind::Assistant, format!("history line {i}"));
        }
        state.busy = true;
        let first = compute_transcript_layout(&state, 80);
        let prefix_ptr = Arc::as_ptr(&first.lines);

        state.apply_worker_event(WorkerEvent::Delta("streaming token 1".into()));
        state.tick = state.tick.wrapping_add(1);
        let second = compute_transcript_layout(&state, 80);
        assert_eq!(
            Arc::as_ptr(&second.lines),
            prefix_ptr,
            "streaming delta and tick must reuse cached historical transcript prefix"
        );
        assert!(second.total_visual_lines >= first.total_visual_lines);

        state.theme = TuiTheme::Light;
        let third = compute_transcript_layout(&state, 80);
        assert_ne!(
            Arc::as_ptr(&third.lines),
            prefix_ptr,
            "theme toggle must invalidate cached styled transcript prefix"
        );
    }

    #[tokio::test]
    async fn delegated_agent_overlay_wraps_without_panicking_on_narrow_terminal() {
        use super::draw_v8_layout;
        use crate::agent::providers::{detect_capabilities, ProviderKind};
        use crate::tui::state::{
            DelegatedAgentCard, DelegatedAgentEvent, TuiState, TuiTheme,
        };
        use ratatui::{backend::TestBackend, Terminal};

        let workspace =
            std::env::temp_dir().join(format!("champ-delegate-ui-{}", std::process::id()));
        let endpoint = crate::agent::llm::LlmEndpoint {
            id: "delegate-ui-test".into(),
            name: "delegate-ui-test".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:9".into(),
            model: "test".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "test", None),
        };
        let ctx = crate::agent::AgentRuntimeContext::new(&workspace, endpoint, false, false).await;
        let mut state = TuiState::new(&workspace, &ctx, TuiTheme::Light);
        let mut card = DelegatedAgentCard::new(
            "del-1",
            "reviewer",
            "Inspect a very long task description that wraps across multiple narrow rows in the terminal panel",
        );
        card.apply(DelegatedAgentEvent::Started);
        card.apply(DelegatedAgentEvent::Activity("Running cargo test on workspace crate".into()));
        state.delegated_agents.insert("del-1".into(), card);
        state.expanded_delegated_agent = Some("del-1".into());

        let mut terminal = Terminal::new(TestBackend::new(60, 18)).unwrap();
        terminal
            .draw(|f| draw_v8_layout(f, &mut state))
            .unwrap();
        let buf = terminal.backend().buffer();
        let rendered = (0..18)
            .map(|y| (0..60).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("Delegated Agent"));
        assert!(rendered.contains("reviewer"));
    }

    #[tokio::test]
    async fn groups_consecutive_read_tool_cards_and_highlights_code_and_diffs() {
        use super::{highlight_code_line, transcript_prefix_lines};
        use crate::agent::providers::{detect_capabilities, ProviderKind};
        use crate::tui::state::{TranscriptKind, TuiState, TuiTheme};
        use crate::tui::theme::ThemeTokens;

        let workspace =
            std::env::temp_dir().join(format!("champ-group-ui-{}", std::process::id()));
        let endpoint = crate::agent::llm::LlmEndpoint {
            id: "group-ui-test".into(),
            name: "group-ui-test".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:9".into(),
            model: "test".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "test", None),
        };
        let ctx = crate::agent::AgentRuntimeContext::new(&workspace, endpoint, false, false).await;
        let mut state = TuiState::new(&workspace, &ctx, TuiTheme::MidnightIndigo);
        state.transcript.clear();
        state.push_item(TranscriptKind::Tool, "▸ FILE · read_file · ✓ · 0.1s · src/main.rs");
        state.push_item(TranscriptKind::Tool, "▸ SEARCH · grep_search · ✓ · 0.1s · foo");
        state.push_item(
            TranscriptKind::Assistant,
            "```diff\n- old_line()\n+ new_line()\n```\n```rust\nfn demo() { let x = \"ok\"; }\n```",
        );

        let rendered = transcript_prefix_lines(&state, 90);
        assert_eq!(rendered.item_line_ranges.len(), state.transcript.len());
        let grouped_text: String = rendered
            .lines
            .iter()
            .take(3)
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            grouped_text.contains("Explored 2 read/search ops (read_file, grep_search)"),
            "expected grouped read card, got: {grouped_text}"
        );
        assert!(grouped_text.contains("click to expand"));

        let tok = ThemeTokens::for_theme(TuiTheme::MidnightIndigo);
        let diff_del = rendered
            .lines
            .iter()
            .find(|l| l.spans.iter().any(|s| s.content.contains("- old_line()")))
            .expect("diff deletion line");
        assert_eq!(diff_del.style.bg, Some(tok.diff_del_bg));
        let diff_add = rendered
            .lines
            .iter()
            .find(|l| l.spans.iter().any(|s| s.content.contains("+ new_line()")))
            .expect("diff addition line");
        assert_eq!(diff_add.style.bg, Some(tok.diff_add_bg));

        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let saved_no_color = std::env::var_os("NO_COLOR");
        std::env::remove_var("NO_COLOR");
        let code_spans = highlight_code_line("fn demo() { let s = \"hi\"; }", &tok);
        assert!(code_spans
            .iter()
            .any(|s| s.content == "fn" && s.style.fg == Some(tok.accent)));
        assert!(code_spans
            .iter()
            .any(|s| s.content == "\"hi\"" && s.style.fg == Some(tok.success)));
        if let Some(v) = saved_no_color {
            std::env::set_var("NO_COLOR", v);
        }
    }

    #[tokio::test]
    async fn rail_shows_mockup_telemetry_and_semantic_colors_and_dedupes_composer_ctx() {
        use super::{adaptive_context_rail_rows, composer_top_render};
        use crate::agent::providers::{detect_capabilities, ProviderKind};
        use crate::tui::state::{TuiState, TuiTheme};

        let workspace =
            std::env::temp_dir().join(format!("champ-rail-dedupe-{}", std::process::id()));
        let endpoint = crate::agent::llm::LlmEndpoint {
            id: "rail-dedupe-test".into(),
            name: "rail-dedupe-test".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:9".into(),
            model: "test".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "test", None),
        };
        let ctx = crate::agent::AgentRuntimeContext::new(&workspace, endpoint, false, false).await;
        let mut state = TuiState::new(&workspace, &ctx, TuiTheme::Light);
        state.route_label = "coding · openai-compatible".into();
        state.index_label = "none (champ index)".into();
        state.tokens_est = 6_400;
        state.context_window = 32_768;

        let (rail_lines, _) = adaptive_context_rail_rows(&state);
        let rail_text: String = rail_lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rail_text.contains("CONTEXT WINDOW"));
        assert!(rail_text.contains("SESSION TELEMETRY"));
        assert!(rail_text.contains("Turns"));
        assert!(rail_text.contains("Tool calls"));
        assert!(rail_text.contains("Files read"));
        assert!(rail_text.contains("Spills"));
        assert!(rail_text.contains("Checkpoints"));
        assert!(rail_text.contains("ACTIVE SEMANTIC COLORS"));
        assert!(rail_text.contains("sem_read"));
        assert!(rail_text.contains("sem_write"));
        assert!(rail_text.contains("sem_shell"));
        assert!(rail_text.contains("sem_mcp"));

        let with_rail: String = composer_top_render(&state, 120, false, true)
            .line
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        let without_rail: String = composer_top_render(&state, 120, false, false)
            .line
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert!(
            !with_rail.contains("ctx "),
            "composer should hide ctx when rail is shown: {with_rail}"
        );
        assert!(
            without_rail.contains("ctx "),
            "composer should show ctx when rail is hidden: {without_rail}"
        );
    }

    #[tokio::test]
    async fn renders_inline_edit_diff_and_shell_cards_with_click_regions() {
        use super::draw_v8_layout;
        use crate::agent::providers::{detect_capabilities, ProviderKind};
        use crate::tui::state::{TuiState, TuiTheme, WorkerEvent};
        use ratatui::{backend::TestBackend, Terminal};

        let workspace =
            std::env::temp_dir().join(format!("champ-rich-cards-{}", std::process::id()));
        let endpoint = crate::agent::llm::LlmEndpoint {
            id: "rich-cards-test".into(),
            name: "rich-cards-test".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:9".into(),
            model: "qwen2.5-coder:14b".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "qwen2.5-coder:14b", None),
        };
        let ctx = crate::agent::AgentRuntimeContext::new(&workspace, endpoint, false, false).await;
        let mut state = TuiState::new(&workspace, &ctx, TuiTheme::Light);
        state.git_branch = Some("develop".into());
        state.index_label = "FTS5 + live".into();
        state.transcript.clear();
        state.push_user_prompt("Fix batch reads".into(), None);

        state.apply_worker_event(WorkerEvent::ToolStart {
            id: "t1".into(),
            name: "edit_file".into(),
            summary: r#"{"path":"cli-rs/src/agent/mod.rs","old_string":"if name == \"read_file\" {","new_string":"if matches!(name, \"read_file\" | \"read_files\") {"}"#.into(),
            path: Some("cli-rs/src/agent/mod.rs".into()),
        });
        state.apply_worker_event(WorkerEvent::ToolResult {
            id: "t1".into(),
            name: "edit_file".into(),
            ok: true,
            summary: "Edited cli-rs/src/agent/mod.rs".into(),
        });

        state.apply_worker_event(WorkerEvent::ToolStart {
            id: "t2".into(),
            name: "run_terminal_cmd".into(),
            summary: r#"{"command":"cargo test --lib"}"#.into(),
            path: None,
        });
        state.apply_worker_event(WorkerEvent::ToolResult {
            id: "t2".into(),
            name: "run_terminal_cmd".into(),
            ok: true,
            summary: "test record_file_read ... ok (0.01s)".into(),
        });

        let mut terminal = Terminal::new(TestBackend::new(140, 38)).unwrap();
        terminal.draw(|f| draw_v8_layout(f, &mut state)).unwrap();
        let buf = terminal.backend().buffer();
        let rendered = (0..38)
            .map(|y| (0..140).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");

        assert!(rendered.contains("champ"));
        assert!(rendered.contains("develop"));
        assert!(rendered.contains("FTS5 + live"));
        assert!(rendered.contains("SUPERVISED"));
        assert!(rendered.contains("qwen2.5-coder:14b"));
        assert!(!rendered.contains("/theme to switch palette"));
        assert!(rendered.contains("edit_file · cli-rs/src/agent/mod.rs"));
        assert!(rendered.contains("+1 / -1 · checkpoint #1"));
        assert!(rendered.contains("run_terminal_cmd · cargo test --lib"));
        assert!(rendered.contains("exit 0"));
        assert!(rendered.contains("Shift+Enter newline"));
        assert!(rendered.contains("ACTIVE SEMANTIC COLORS"));
        assert!(state.click_regions.composer_model.is_some());
        assert!(state.click_regions.composer_mode.is_some());
        assert!(
            state.click_regions.tool_card_rows.len() >= 2,
            "expected clickable tool card rows for edit and shell cards"
        );
    }

    #[tokio::test]
    async fn renders_full_mockup_scene_and_optionally_dumps_buffer() {
        use super::draw_v8_layout;
        use crate::agent::providers::{detect_capabilities, ProviderKind};
        use crate::tui::state::{TranscriptKind, TuiState, TuiTheme, WorkerEvent};
        use ratatui::{backend::TestBackend, style::Color, style::Modifier, Terminal};

        let workspace = std::path::PathBuf::from("/home/dk/Documents/git/vs-code-plugin");
        let endpoint = crate::agent::llm::LlmEndpoint {
            id: "mockup-proof".into(),
            name: "ollama".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:11434".into(),
            model: "qwen2.5-coder:14b".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "qwen2.5-coder:14b", None),
        };
        let ctx = crate::agent::AgentRuntimeContext::new(&workspace, endpoint, false, false).await;
        let theme = std::env::var("CHAMP_DUMP_THEME")
            .ok()
            .and_then(|name| TuiTheme::parse_name(&name))
            .unwrap_or(TuiTheme::Light);
        let mut state = TuiState::new(&workspace, &ctx, theme);
        state.provider_label = String::new();
        state.model_label = "qwen2.5-coder:14b".into();
        state.git_branch = Some("develop".into());
        state.index_label = "FTS5 + live".into();
        state.doctor_dot = "ok".into();
        state.health_latency_ms = Some(1);
        state.tokens_est = 15_400;
        state.context_window = 32_000;
        state.checkpoint_count = 13;
        state.input = "Run the Rust index benchmark and summarize recall@3".into();
        state.cursor_pos = state.input.len();
        state.transcript.clear();

        state.push_user_prompt(
            "Scan the indexing pipeline and fix why batch reads trigger false edit warnings.".into(),
            None,
        );
        if let Some(u) = state.transcript.last_mut() {
            u.meta_right = Some("19:48".into());
        }

        for (id, name, path) in [
            ("r1", "file_search", "cli-rs/src/index/mod.rs"),
            ("r2", "grep_search", "cli-rs/src/agent/mod.rs"),
            ("r3", "read_files", "cli-rs/src/agent/tools.rs"),
        ] {
            state.apply_worker_event(WorkerEvent::ToolStart {
                id: id.into(),
                name: name.into(),
                summary: format!(r#"{{"path":"{path}"}}"#),
                path: Some(path.into()),
            });
            state.apply_worker_event(WorkerEvent::ToolResult {
                id: id.into(),
                name: name.into(),
                ok: true,
                summary: format!("read {path}"),
            });
            if let Some(rec) = state.tool_records.last_mut() {
                rec.duration = Some(std::time::Duration::from_millis(61));
            }
        }

        state.apply_worker_event(WorkerEvent::ToolStart {
            id: "e1".into(),
            name: "edit_file".into(),
            summary: r#"{"path":"cli-rs/src/agent/mod.rs","old_string":"if pair.0 && name_c == \"read_file\" {\n    record_file_read(ctx, &args_c);\n}","new_string":"if pair.0 && matches!(name_c.as_str(), \"read_file\" | \"read_files\") {\n    record_file_read(ctx, &args_c);\n}"}"#.into(),
            path: Some("cli-rs/src/agent/mod.rs".into()),
        });
        state.apply_worker_event(WorkerEvent::ToolResult {
            id: "e1".into(),
            name: "edit_file".into(),
            ok: true,
            summary: "Edited cli-rs/src/agent/mod.rs".into(),
        });

        state.apply_worker_event(WorkerEvent::ToolStart {
            id: "s1".into(),
            name: "run_terminal_cmd".into(),
            summary: r#"{"command":"cargo test --lib -- record_file_read"}"#.into(),
            path: None,
        });
        state.apply_worker_event(WorkerEvent::ToolResult {
            id: "s1".into(),
            name: "run_terminal_cmd".into(),
            ok: true,
            summary: "test record_file_read_tracks_batch_read_files_paths ... ok (0.01s)\nexit code: 0".into(),
        });
        if let Some(rec) = state.tool_records.last_mut() {
            rec.duration = Some(std::time::Duration::from_millis(4200));
        }

        state.push_item(
            TranscriptKind::Assistant,
            "Fixed! read_files now records every path in ctx.files_read across both parallel and sequential execution paths.\n```rust\n// Inline syntax-highlighted snippet using active theme tokens\nif let Some(paths) = args.get(\"paths\").and_then(|v| v.as_array()) {\n    for rel in paths.iter().filter_map(|v| v.as_str()) {\n        ctx.files_read.insert(rel.to_string(), mtime);\n    }\n}\n```",
        );
        if let Some(a) = state.transcript.last_mut() {
            a.meta_right = Some("1.8s · 12.4k tok · 1 tool group".into());
        }
        state.invalidate_transcript_layout();

        let (w, h) = (153u16, 40u16);
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw_v8_layout(f, &mut state)).unwrap();

        let buf = terminal.backend().buffer();
        let text = (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Explored 3 files"));
        assert!(text.contains("edit_file · cli-rs/src/agent/mod.rs"));
        assert!(text.contains("checkpoint #14"));
        assert!(text.contains("run_terminal_cmd · cargo test --lib -- record_file_read"));
        assert!(text.contains("exit 0 · 4.2s"));
        assert!(text.contains("ACTIVE SEMANTIC COLORS"));

        if let Ok(dump_path) = std::env::var("CHAMP_DUMP_FRAME_JSON") {
            let tok = crate::tui::theme::ThemeTokens::for_theme(state.theme);
            let rgb = |c: Color, fallback: [u8; 3]| -> [u8; 3] {
                match c {
                    Color::Rgb(r, g, b) => [r, g, b],
                    _ => fallback,
                }
            };
            let def_bg = rgb(tok.bg, [249, 250, 251]);
            let def_fg = rgb(tok.fg_primary, [17, 24, 39]);
            let mut cells = Vec::with_capacity((w as usize) * (h as usize));
            for y in 0..h {
                for x in 0..w {
                    let cell = &buf[(x, y)];
                    cells.push(serde_json::json!({
                        "x": x,
                        "y": y,
                        "sym": cell.symbol(),
                        "fg": rgb(cell.fg, def_fg),
                        "bg": rgb(cell.bg, def_bg),
                        "bold": cell.modifier.contains(Modifier::BOLD),
                        "italic": cell.modifier.contains(Modifier::ITALIC),
                    }));
                }
            }
            let payload = serde_json::json!({
                "width": w,
                "height": h,
                "default_bg": def_bg,
                "cells": cells,
            });
            std::fs::write(&dump_path, serde_json::to_string(&payload).unwrap()).unwrap();
        }
    }
}

/// Build the Adaptive Cockpit Context Rail lines together with interactive row mappings.
fn rail_kv_line<'a>(
    key: &str,
    val: &str,
    key_style: Style,
    val_style: Style,
    width: usize,
) -> Line<'a> {
    let key_w = Span::raw(key).width();
    let max_val_w = width.saturating_sub(key_w + 1).max(4);
    let shown_val = truncate_chars(val, max_val_w);
    let val_w = Span::raw(shown_val.as_str()).width();
    let gap = width.saturating_sub(key_w + val_w).max(1);
    Line::from(vec![
        Span::styled(key.to_string(), key_style),
        Span::raw(" ".repeat(gap)),
        Span::styled(shown_val, val_style),
    ])
}

fn format_compact_tokens(n: usize) -> String {
    if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

fn context_level(pct: usize, tok: &super::theme::ThemeTokens) -> (ratatui::style::Color, &'static str) {
    if pct >= 85 {
        (tok.error, "Compact Soon")
    } else if pct >= 70 {
        (tok.warning, "Warm")
    } else {
        (tok.success, "Healthy")
    }
}

fn compact_rail_index(index_label: &str) -> &str {
    if index_label == "none (champ index)" {
        "none · /index"
    } else {
        index_label
    }
}

struct ContextRailSections<'a> {
    ctx_lines: Vec<Line<'a>>,
    telemetry_lines: Vec<Line<'a>>,
    telemetry_rows: Vec<(usize, ActiveInspector)>,
    legend_lines: Vec<Line<'a>>,
}

fn count_grouped_read_runs(state: &TuiState) -> usize {
    let items = &state.transcript;
    let mut grouped_runs = 0usize;
    let mut idx = 0usize;
    while idx < items.len() {
        if read_tool_name_if_groupable(&items[idx], state).is_some() {
            let mut end = idx + 1;
            while end < items.len() && read_tool_name_if_groupable(&items[end], state).is_some() {
                end += 1;
            }
            if end - idx >= 2 {
                grouped_runs += 1;
            }
            idx = end;
        } else {
            idx += 1;
        }
    }
    grouped_runs
}

fn rail_card_title_line<'a>(
    title: &str,
    hint: Option<&str>,
    width: usize,
    tok: &super::theme::ThemeTokens,
) -> Line<'a> {
    let title_style = Style::default()
        .fg(tok.fg_secondary)
        .add_modifier(Modifier::BOLD);
    if let Some(hint_text) = hint {
        let hint_style = Style::default().fg(tok.fg_tertiary);
        rail_kv_line(title, hint_text, title_style, hint_style, width)
    } else {
        Line::from(Span::styled(title.to_string(), title_style))
    }
}

fn context_rail_sections<'a>(state: &TuiState, card_inner_w: usize) -> ContextRailSections<'a> {
    let t = state.theme;
    let tok = super::theme::ThemeTokens::for_theme(t);
    let w = card_inner_w.max(16);
    let pct = state
        .tokens_est
        .saturating_mul(100)
        .checked_div(state.context_window)
        .unwrap_or(0)
        .min(100);
    let bar_w = w;
    let filled = (pct.saturating_mul(bar_w)) / 100;
    let bar_filled = "▄".repeat(filled);
    let bar_empty = "▄".repeat(bar_w.saturating_sub(filled));
    let (ctx_color, ctx_state) = context_level(pct, &tok);
    let key_style = Style::default().fg(tok.fg_secondary);
    let val_style = Style::default().fg(tok.fg_primary);
    let val_bold = Style::default()
        .fg(tok.fg_primary)
        .add_modifier(Modifier::BOLD);

    let used_label = format!(
        "{} / {}",
        format_compact_tokens(state.tokens_est),
        format_compact_tokens(state.context_window)
    );
    let mode_upper = match state.effective_permission_profile.as_str() {
        "read-only" => "READ-ONLY",
        "autonomous" => "AUTONOMOUS",
        _ => match state.mode_label.to_ascii_lowercase().as_str() {
            "read-only" => "READ-ONLY",
            "autonomous" => "AUTONOMOUS",
            _ => "SUPERVISED",
        },
    };
    let mode_val = match state.mode_locked_reason.as_deref() {
        Some("--yes") => format!("{mode_upper} (--yes)"),
        Some(_) => format!("{mode_upper} (locked)"),
        None => mode_upper.to_string(),
    };
    let mode_color = match mode_upper {
        "READ-ONLY" => tok.sem_read,
        "AUTONOMOUS" => tok.error,
        _ => tok.warning,
    };
    let ctx_lines = vec![
        rail_card_title_line("CONTEXT WINDOW", None, w, &tok),
        rail_kv_line("Used", &used_label, key_style, val_bold, w),
        Line::from(vec![
            Span::styled(bar_filled, Style::default().fg(ctx_color)),
            Span::styled(bar_empty, Style::default().fg(tok.border)),
        ]),
        rail_kv_line(
            "State",
            ctx_state,
            key_style,
            Style::default().fg(ctx_color).add_modifier(Modifier::BOLD),
            w,
        ),
        rail_kv_line(
            "Mode",
            &mode_val,
            key_style,
            Style::default()
                .fg(mode_color)
                .add_modifier(Modifier::BOLD),
            w,
        ),
    ];

    let turns = state
        .transcript
        .iter()
        .filter(|it| it.kind == TranscriptKind::User)
        .count();
    let tool_calls = state.tool_records.len();
    let grouped_runs = count_grouped_read_runs(state);
    let tool_calls_val = if grouped_runs > 0 {
        format!("{tool_calls} ({grouped_runs} grouped)")
    } else {
        tool_calls.to_string()
    };
    let mut read_targets = std::collections::BTreeSet::new();
    let mut spills = 0usize;
    for rec in &state.tool_records {
        if matches!(
            rec.name.as_str(),
            "read_file" | "read_files" | "file_search" | "grep_search"
        ) {
            if let Some(target) = rec.target.as_deref() {
                if !target.is_empty() {
                    read_targets.insert(target);
                }
            }
        }
        if rec.output_tail.contains("full output saved to ") {
            spills += 1;
        }
    }
    let files_read_val = if read_targets.is_empty() {
        "0".to_string()
    } else if w >= 26 {
        format!("{} line-numbered", read_targets.len())
    } else {
        format!("{} files", read_targets.len())
    };
    let spill_style = if spills == 0 {
        Style::default()
            .fg(tok.success)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(tok.warning)
            .add_modifier(Modifier::BOLD)
    };

    let mut telemetry_lines = vec![rail_card_title_line("SESSION TELEMETRY", None, w, &tok)];
    let mut telemetry_rows = Vec::new();

    if let Some(ssh) = &state.ssh_info {
        let color = if ssh.connected { t.ok() } else { t.warn() };
        let ssh_val = format!("{} · {}ms", ssh.target.ssh_destination(), ssh.latency_ms);
        telemetry_lines.push(rail_kv_line(
            "SSH",
            &ssh_val,
            key_style,
            Style::default().fg(color),
            w,
        ));
        telemetry_lines.push(rail_kv_line(
            "Client",
            &ssh.openssh_version,
            key_style,
            val_style,
            w,
        ));
    }

    let idx_short = compact_rail_index(&state.index_label);
    let idx_indexed = !idx_short.starts_with("none");
    let idx_style = if idx_indexed {
        Style::default()
            .fg(tok.success)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(tok.fg_secondary)
    };
    telemetry_lines.push(rail_kv_line("Index", idx_short, key_style, idx_style, w));
    telemetry_lines.push(rail_kv_line("Turns", &turns.to_string(), key_style, val_bold, w));
    telemetry_lines.push(rail_kv_line("Tool calls", &tool_calls_val, key_style, val_bold, w));
    telemetry_lines.push(rail_kv_line("Files read", &files_read_val, key_style, val_bold, w));
    telemetry_lines.push(rail_kv_line("Spills", &spills.to_string(), key_style, spill_style, w));
    telemetry_lines.push(rail_kv_line(
        "Checkpoints",
        &state.checkpoint_count.to_string(),
        key_style,
        val_bold,
        w,
    ));

    let diag_label = format_lsp_rail_diag_label(&state.lsp_diagnostics);
    let diag_color = match &state.lsp_diagnostics.status {
        LspDiagnosticsStatus::ServerError { .. } => tok.error,
        LspDiagnosticsStatus::Stale => tok.warning,
        LspDiagnosticsStatus::Ready if state.lsp_diagnostics.error_count() > 0 => tok.error,
        LspDiagnosticsStatus::Ready if state.lsp_diagnostics.warning_count() > 0 => tok.warning,
        LspDiagnosticsStatus::Loading => tok.fg_tertiary,
        LspDiagnosticsStatus::Empty | LspDiagnosticsStatus::Ready => tok.success,
    };

    let show_plan = !state.plan_items.is_empty() || state.rail_overlay_open;
    let show_diffs = !state.plan_items.is_empty() || state.rail_overlay_open;
    let show_diags = state.lsp_diagnostics.has_diagnostics()
        || matches!(
            state.lsp_diagnostics.status,
            LspDiagnosticsStatus::ServerError { .. } | LspDiagnosticsStatus::Stale
        )
        || state.rail_overlay_open;
    let jobs = state.active_job_count();
    let show_jobs = jobs > 0 || state.rail_overlay_open;
    let show_mcp = (!state.mcp_summary.is_empty() && state.mcp_summary != "0 configured")
        || state.rail_overlay_open;

    if show_diffs {
        telemetry_rows.push((telemetry_lines.len(), ActiveInspector::Diffs));
        telemetry_lines.push(rail_kv_line(
            "Diffs",
            &format!("{} ▸", state.changed_files.len()),
            key_style,
            Style::default().fg(if !state.changed_files.is_empty() {
                tok.warning
            } else {
                tok.fg_primary
            }),
            w,
        ));
    }

    if show_plan {
        let plan_total = state.plan_items.len();
        let plan_done = state.plan_done_count();
        let plan_label = if plan_total == 0 {
            "none ▸".to_string()
        } else {
            format!("{plan_done}/{plan_total} ▸")
        };
        telemetry_rows.push((telemetry_lines.len(), ActiveInspector::Plan));
        telemetry_lines.push(rail_kv_line("Plan", &plan_label, key_style, val_style, w));
    }

    if show_diags {
        let diag_shown = format_lsp_cockpit_badge(&state.lsp_diagnostics)
            .unwrap_or_else(|| diag_label.clone());
        telemetry_rows.push((telemetry_lines.len(), ActiveInspector::Lsp));
        telemetry_lines.push(rail_kv_line(
            "Diags",
            &format!("{diag_shown} ▸"),
            key_style,
            Style::default().fg(diag_color),
            w,
        ));
    }

    if show_jobs {
        telemetry_rows.push((telemetry_lines.len(), ActiveInspector::Jobs));
        telemetry_lines.push(rail_kv_line(
            "Jobs",
            &format!("{jobs} running ▸"),
            key_style,
            Style::default().fg(if jobs > 0 {
                tok.accent
            } else {
                tok.fg_primary
            }),
            w,
        ));
    }

    if show_mcp {
        telemetry_rows.push((telemetry_lines.len(), ActiveInspector::Mcp));
        telemetry_lines.push(rail_kv_line(
            "MCP",
            &format!("{} ▸", state.mcp_summary),
            key_style,
            val_style,
            w,
        ));
    }

    let sem_row = |color: ratatui::style::Color, label: &str, token_name: &str| {
        let left_text = format!("┃ {label}");
        let left_w = Span::raw(&left_text).width();
        let right_w = Span::raw(token_name).width();
        let gap = w.saturating_sub(left_w + right_w).max(1);
        Line::from(vec![
            Span::styled("┃ ", Style::default().fg(color)),
            Span::styled(label.to_string(), Style::default().fg(color)),
            Span::raw(" ".repeat(gap)),
            Span::styled(token_name.to_string(), val_bold),
        ])
    };
    let legend_lines = vec![
        rail_card_title_line("ACTIVE SEMANTIC COLORS", None, w, &tok),
        sem_row(tok.sem_read, "read / search", "sem_read"),
        sem_row(tok.sem_write, "write / edit", "sem_write"),
        sem_row(tok.sem_shell, "shell / exec", "sem_shell"),
        sem_row(tok.sem_mcp, "mcp / plugin", "sem_mcp"),
    ];

    ContextRailSections {
        ctx_lines,
        telemetry_lines,
        telemetry_rows,
        legend_lines,
    }
}

pub fn adaptive_context_rail_rows<'a>(
    state: &TuiState,
) -> (Vec<Line<'a>>, Vec<(usize, ActiveInspector)>) {
    let ContextRailSections {
        ctx_lines,
        telemetry_lines,
        telemetry_rows,
        legend_lines,
    } = context_rail_sections(state, 28);

    let mut lines = ctx_lines;
    lines.push(Line::from(""));
    let telemetry_offset = lines.len();
    let row_map = telemetry_rows
        .into_iter()
        .map(|(i, inspector)| (telemetry_offset + i, inspector))
        .collect();
    lines.extend(telemetry_lines);
    lines.push(Line::from(""));
    lines.extend(legend_lines);

    (lines, row_map)
}

fn render_context_rail(
    f: &mut Frame,
    state: &mut TuiState,
    rail_rect: Rect,
    bg: ratatui::style::Color,
) {
    let tok = super::theme::ThemeTokens::for_theme(state.theme);
    f.render_widget(
        Block::default()
            .borders(Borders::LEFT)
            .border_style(Style::default().fg(tok.border))
            .style(Style::default().bg(bg).fg(tok.fg_primary)),
        rail_rect,
    );

    if rail_rect.width < 12 || rail_rect.height < 6 {
        return;
    }

    let inner_x = rail_rect.x.saturating_add(2);
    let inner_w = rail_rect.width.saturating_sub(3);
    let card_content_w = inner_w.saturating_sub(4) as usize;
    let mut y = rail_rect.y;
    let bottom = rail_rect.bottom();

    let ContextRailSections {
        ctx_lines,
        telemetry_lines,
        telemetry_rows,
        legend_lines,
    } = context_rail_sections(state, card_content_w);

    let draw_card =
        |f: &mut Frame, lines: Vec<Line<'static>>, y: u16, bottom: u16| -> Option<Rect> {
            let avail = bottom.saturating_sub(y);
            if avail < 3 {
                return None;
            }
            let h = (lines.len() as u16 + 2).min(avail);
            let card_rect = Rect::new(inner_x, y, inner_w, h);
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(ratatui::widgets::BorderType::Rounded)
                .border_style(Style::default().fg(tok.border))
                .padding(ratatui::widgets::Padding::horizontal(1))
                .style(Style::default().bg(tok.elevated_bg).fg(tok.fg_primary));
            let content_rect = block.inner(card_rect);
            f.render_widget(
                Paragraph::new(lines)
                    .block(block)
                    .style(Style::default().bg(tok.elevated_bg).fg(tok.fg_primary)),
                card_rect,
            );
            Some(content_rect)
        };

    if let Some(ctx_inner) = draw_card(f, ctx_lines, y, bottom) {
        // Row index 4 inside CONTEXT WINDOW is the Mode row — keep it clickable.
        let mode_y = ctx_inner.y.saturating_add(4);
        if mode_y < ctx_inner.bottom() {
            state.click_regions.composer_mode = Some(Rect {
                x: ctx_inner.x,
                y: mode_y,
                width: ctx_inner.width,
                height: 1,
            });
        }
        y = ctx_inner.bottom().saturating_add(2);
    }

    if let Some(tel_inner) = draw_card(f, telemetry_lines, y, bottom) {
        record_rail_click_regions(state, tel_inner, &telemetry_rows);
        y = tel_inner.bottom().saturating_add(2);
    }

    let _ = draw_card(f, legend_lines, y, bottom);
}

pub fn adaptive_context_rail_lines<'a>(state: &TuiState) -> Vec<Line<'a>> {
    adaptive_context_rail_rows(state).0
}

struct TranscriptRenderResult {
    lines: Vec<Line<'static>>,
    last_error_action_line_idx: Option<usize>,
    item_line_ranges: Vec<(usize, usize)>,
    tool_card_line_ranges: Vec<(usize, usize, usize)>,
}

#[derive(Clone)]
pub(crate) struct TranscriptPrefixLayout {
    pub lines: Arc<[Line<'static>]>,
    pub last_error_action_line_idx: Option<usize>,
    pub item_line_ranges: Arc<[(usize, usize)]>,
    pub tool_card_line_ranges: Arc<[(usize, usize, usize)]>,
    pub item_visual_starts: Arc<[usize]>,
    pub item_visual_heights: Arc<[usize]>,
    pub transcript_visual_total: usize,
}

#[derive(Clone)]
pub(crate) struct TranscriptLayout {
    pub lines: Arc<[Line<'static>]>,
    pub tail_lines: Vec<Line<'static>>,
    pub last_error_action_line_idx: Option<usize>,
    pub item_line_ranges: Arc<[(usize, usize)]>,
    pub tool_card_line_ranges: Arc<[(usize, usize, usize)]>,
    pub item_visual_starts: Arc<[usize]>,
    pub item_visual_heights: Arc<[usize]>,
    pub transcript_visual_total: usize,
    pub total_visual_lines: usize,
}

fn compute_transcript_prefix_layout(state: &TuiState, width: u16) -> TranscriptPrefixLayout {
    if let Some((cached_width, revision, theme, prefix)) =
        state.transcript_layout_cache.borrow().as_ref()
    {
        if *cached_width == width
            && *revision == state.transcript_layout_revision
            && *theme == state.theme
        {
            return prefix.clone();
        }
    }
    let rendered = transcript_prefix_lines(state, width);
    let mut item_visual_starts = Vec::with_capacity(rendered.item_line_ranges.len());
    let mut item_visual_heights = Vec::with_capacity(rendered.item_line_ranges.len());
    let mut running_row = 0usize;

    for &(start, end) in &rendered.item_line_ranges {
        let h = wrapped_line_count(&rendered.lines[start..end], width);
        item_visual_starts.push(running_row);
        item_visual_heights.push(h);
        running_row += h;
    }

    let prefix = TranscriptPrefixLayout {
        lines: Arc::from(rendered.lines),
        last_error_action_line_idx: rendered.last_error_action_line_idx,
        item_line_ranges: Arc::from(rendered.item_line_ranges),
        tool_card_line_ranges: Arc::from(rendered.tool_card_line_ranges),
        item_visual_starts: Arc::from(item_visual_starts),
        item_visual_heights: Arc::from(item_visual_heights),
        transcript_visual_total: running_row,
    };
    *state.transcript_layout_cache.borrow_mut() = Some((
        width,
        state.transcript_layout_revision,
        state.theme,
        prefix.clone(),
    ));
    prefix
}

pub(crate) fn compute_transcript_layout(state: &TuiState, width: u16) -> TranscriptLayout {
    let prefix = compute_transcript_prefix_layout(state, width);
    let tail_lines = live_tail_lines(state, width);
    let tail_h = wrapped_line_count(&tail_lines, width);
    let total_visual_lines = prefix.transcript_visual_total + tail_h;

    TranscriptLayout {
        lines: prefix.lines,
        tail_lines,
        last_error_action_line_idx: prefix.last_error_action_line_idx,
        item_line_ranges: prefix.item_line_ranges,
        tool_card_line_ranges: prefix.tool_card_line_ranges,
        item_visual_starts: prefix.item_visual_starts,
        item_visual_heights: prefix.item_visual_heights,
        transcript_visual_total: prefix.transcript_visual_total,
        total_visual_lines,
    }
}

pub(crate) fn anchor_from_scroll_top(
    layout: &TranscriptLayout,
    scroll_top: usize,
) -> super::state::TranscriptScrollAnchor {
    if layout.item_visual_starts.is_empty() {
        return super::state::TranscriptScrollAnchor {
            item_index: 0,
            line_offset: scroll_top,
        };
    }
    if scroll_top >= layout.transcript_visual_total {
        return super::state::TranscriptScrollAnchor {
            item_index: layout.item_visual_starts.len(),
            line_offset: scroll_top.saturating_sub(layout.transcript_visual_total),
        };
    }
    let idx = layout
        .item_visual_starts
        .partition_point(|&start| start <= scroll_top)
        .saturating_sub(1);
    let line_offset = scroll_top.saturating_sub(layout.item_visual_starts[idx]);
    super::state::TranscriptScrollAnchor {
        item_index: idx,
        line_offset,
    }
}

pub(crate) fn scroll_top_from_anchor(
    layout: &TranscriptLayout,
    anchor: super::state::TranscriptScrollAnchor,
    max_scroll: usize,
) -> usize {
    if anchor.item_index < layout.item_visual_starts.len() {
        let start = layout.item_visual_starts[anchor.item_index];
        let height = layout.item_visual_heights[anchor.item_index];
        let clamped_offset = anchor.line_offset.min(height.saturating_sub(1));
        start.saturating_add(clamped_offset).min(max_scroll)
    } else {
        layout
            .transcript_visual_total
            .saturating_add(anchor.line_offset)
            .min(max_scroll)
    }
}

fn parse_inline_markdown_spans(
    text: &str,
    base: Style,
    code_style: Style,
) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut buf = String::new();
    let bytes = text.as_bytes();
    let mut i = 0;

    let flush = |buf: &mut String, style: Style, out: &mut Vec<Span<'static>>| {
        if !buf.is_empty() {
            out.push(Span::styled(std::mem::take(buf), style));
        }
    };

    while i < text.len() {
        // Inline code: `code`
        if bytes[i] == b'`' {
            if let Some(rel_end) = text[i + 1..].find('`') {
                flush(&mut buf, base, &mut spans);
                let code = &text[i + 1..i + 1 + rel_end];
                spans.push(Span::styled(code.to_string(), code_style));
                i += rel_end + 2;
                continue;
            }
        }
        // Markdown links: [label](url)
        if bytes[i] == b'[' {
            if let Some(close_bracket) = text[i + 1..].find("](") {
                let label_start = i + 1;
                let label_end = label_start + close_bracket;
                let url_start = label_end + 2;
                if let Some(url_rel_end) = text[url_start..].find(')') {
                    let label = &text[label_start..label_end];
                    let url = &text[url_start..url_start + url_rel_end];
                    if !label.is_empty() && !url.is_empty() && !label.contains('\n') {
                        flush(&mut buf, base, &mut spans);
                        spans.push(Span::styled(
                            label.to_string(),
                            code_style
                                .bg(base.bg.unwrap_or(ratatui::style::Color::Reset))
                                .add_modifier(Modifier::UNDERLINED),
                        ));
                        spans.push(Span::styled(
                            format!(" ({url})"),
                            base.add_modifier(Modifier::DIM),
                        ));
                        i = url_start + url_rel_end + 1;
                        continue;
                    }
                }
            }
        }
        // Bold + italic: ***text***
        if text[i..].starts_with("***") {
            if let Some(rel_end) = text[i + 3..].find("***") {
                if rel_end > 0 {
                    flush(&mut buf, base, &mut spans);
                    let inner = &text[i + 3..i + 3 + rel_end];
                    spans.push(Span::styled(
                        inner.to_string(),
                        base.add_modifier(Modifier::BOLD | Modifier::ITALIC),
                    ));
                    i += rel_end + 6;
                    continue;
                }
            }
        }
        // Bold: **text** or __text__
        if text[i..].starts_with("**") {
            if let Some(rel_end) = text[i + 2..].find("**") {
                if rel_end > 0 {
                    flush(&mut buf, base, &mut spans);
                    let bold = &text[i + 2..i + 2 + rel_end];
                    spans.push(Span::styled(
                        bold.to_string(),
                        base.add_modifier(Modifier::BOLD),
                    ));
                    i += rel_end + 4;
                    continue;
                }
            }
        }
        // Italic: *text* (non-space right after opening `*`)
        if bytes[i] == b'*'
            && !text[i..].starts_with("**")
            && text[i + 1..].chars().next().is_some_and(|c| !c.is_whitespace())
        {
            if let Some(rel_end) = text[i + 1..].find('*') {
                if rel_end > 0 && !text[i + 1..i + 1 + rel_end].ends_with(' ') {
                    flush(&mut buf, base, &mut spans);
                    let italic = &text[i + 1..i + 1 + rel_end];
                    spans.push(Span::styled(
                        italic.to_string(),
                        base.add_modifier(Modifier::ITALIC),
                    ));
                    i += rel_end + 2;
                    continue;
                }
            }
        }
        // Italic: _text_ (only at word boundaries so snake_case identifiers stay untouched)
        let prev_is_boundary = i == 0
            || text[..i]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_alphanumeric() && c != '_');
        if bytes[i] == b'_'
            && prev_is_boundary
            && !text[i..].starts_with("__")
            && text[i + 1..].chars().next().is_some_and(|c| !c.is_whitespace() && c != '_')
        {
            if let Some(rel_end) = text[i + 1..].find('_') {
                let after_idx = i + 1 + rel_end + 1;
                let next_is_boundary = after_idx >= text.len()
                    || text[after_idx..]
                        .chars()
                        .next()
                        .is_some_and(|c| !c.is_alphanumeric() && c != '_');
                if rel_end > 0
                    && next_is_boundary
                    && !text[i + 1..i + 1 + rel_end].ends_with(' ')
                {
                    flush(&mut buf, base, &mut spans);
                    let italic = &text[i + 1..i + 1 + rel_end];
                    spans.push(Span::styled(
                        italic.to_string(),
                        base.add_modifier(Modifier::ITALIC),
                    ));
                    i = after_idx;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        buf.push(ch);
        i += ch.len_utf8();
    }
    flush(&mut buf, base, &mut spans);
    if spans.is_empty() {
        spans.push(Span::styled(String::new(), base));
    }
    spans
}

fn wrap_line_for_gutter(line: &str, max_content_width: usize) -> Vec<String> {
    if max_content_width == 0 || line.is_empty() {
        return vec![line.to_string()];
    }
    let mut out = Vec::new();
    let mut current = String::new();
    let mut current_w = 0usize;

    for token in line.split_inclusive(' ') {
        let tok_w = Span::raw(token).width();
        if current_w > 0 && current_w + tok_w > max_content_width {
            out.push(current.trim_end().to_string());
            current.clear();
            current_w = 0;
        }
        if tok_w > max_content_width && current_w == 0 {
            let mut chunk = String::new();
            let mut chunk_w = 0usize;
            for ch in token.chars() {
                let cw = Span::raw(ch.to_string()).width().max(1);
                if chunk_w > 0 && chunk_w + cw > max_content_width {
                    out.push(std::mem::take(&mut chunk));
                    chunk_w = 0;
                }
                chunk.push(ch);
                chunk_w += cw;
            }
            if !chunk.is_empty() {
                current = chunk;
                current_w = chunk_w;
            }
        } else {
            current.push_str(token);
            current_w += tok_w;
        }
    }
    if !current.is_empty() || out.is_empty() {
        out.push(current.trim_end().to_string());
    }
    out
}

fn pad_card_line(
    mut spans: Vec<Span<'static>>,
    card_w: usize,
    bg: ratatui::style::Color,
) -> Line<'static> {
    let style = Style::default().bg(bg);
    if card_w > 0 {
        let cur_w: usize = spans.iter().map(Span::width).sum();
        if cur_w < card_w {
            spans.push(Span::styled(" ".repeat(card_w - cur_w), style));
        }
    }
    Line::from(spans).style(style)
}

fn pad_card_line_with_right_meta(
    mut spans: Vec<Span<'static>>,
    right_meta: Option<(&str, Style)>,
    card_w: usize,
    bg: ratatui::style::Color,
) -> Line<'static> {
    let style = Style::default().bg(bg);
    if card_w > 0 {
        let cur_w: usize = spans.iter().map(Span::width).sum();
        if let Some((meta, meta_style)) = right_meta {
            let meta_w = Span::raw(meta).width();
            if cur_w + meta_w + 2 <= card_w {
                spans.push(Span::styled(
                    " ".repeat(card_w - cur_w - meta_w),
                    style,
                ));
                spans.push(Span::styled(meta.to_string(), meta_style));
                return Line::from(spans).style(style);
            }
        }
        if cur_w < card_w {
            spans.push(Span::styled(" ".repeat(card_w - cur_w), style));
        }
    }
    Line::from(spans).style(style)
}

pub fn highlight_code_line(line: &str, tok: &super::theme::ThemeTokens) -> Vec<Span<'static>> {
    super::syntax::highlight_code_line_for_lang(super::syntax::SyntaxLang::Generic, line, tok)
}

fn is_markdown_table_row(line: &str) -> bool {
    let t = line.trim();
    t.starts_with('|') && t.ends_with('|') && t.matches('|').count() >= 2
}

fn is_markdown_table_separator(line: &str) -> bool {
    let t = line.trim();
    if !is_markdown_table_row(t) {
        return false;
    }
    let cells = split_table_cells(t);
    !cells.is_empty()
        && cells.iter().all(|c| {
            let trimmed = c.trim();
            !trimmed.is_empty()
                && trimmed.chars().all(|ch| matches!(ch, '-' | ':' | ' '))
                && trimmed.contains('-')
        })
}

fn split_table_cells(line: &str) -> Vec<String> {
    let inner = line.trim().trim_start_matches('|').trim_end_matches('|');
    inner.split('|').map(|s| s.trim().to_string()).collect()
}

fn parse_list_prefix(line: &str) -> Option<(String, String, &str)> {
    let indent_len = line.len() - line.trim_start_matches(' ').len();
    let indent = &line[..indent_len];
    let rest = &line[indent_len..];
    if let Some(body) = rest
        .strip_prefix("- ")
        .or_else(|| rest.strip_prefix("* "))
        .or_else(|| rest.strip_prefix("+ "))
    {
        return Some((indent.to_string(), "• ".to_string(), body));
    }
    let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len > 0 && digits_len <= 4 {
        let after_digits = &rest[digits_len..];
        if let Some(body) = after_digits
            .strip_prefix(". ")
            .or_else(|| after_digits.strip_prefix(") "))
        {
            let marker = format!("{} ", &rest[..digits_len + 1]);
            return Some((indent.to_string(), marker, body));
        }
    }
    None
}

/// Shared Markdown block renderer used identically for finalized Assistant items AND
/// live streaming (`streaming_buf`), eliminating end-of-turn reflow.
#[allow(clippy::too_many_arguments)]
fn render_assistant_markdown_lines(
    text: &str,
    width: u16,
    card_w: usize,
    content_w: usize,
    bar_color: ratatui::style::Color,
    card_bg: ratatui::style::Color,
    tok: &super::theme::ThemeTokens,
    mut role_glyph_pending: bool,
    mut inline_right_meta: Option<String>,
    out: &mut Vec<Line<'static>>,
) {
    let base_text_style = Style::default().fg(tok.fg_primary).bg(card_bg);
    let code_style = Style::default().fg(tok.accent).bg(tok.user_card_bg);
    let fence_border_w = content_w.clamp(12, 80);

    let raw_lines: Vec<&str> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();

    let mut in_fence = false;
    let mut fence_char = '`';
    let mut fence_lang = super::syntax::SyntaxLang::Generic;
    let mut idx = 0usize;

    let push_padded = |spans: Vec<Span<'static>>,
                       line_bg: ratatui::style::Color,
                       inline_right_meta: &mut Option<String>,
                       out: &mut Vec<Line<'static>>| {
        if let Some(rm) = inline_right_meta.take() {
            out.push(pad_card_line_with_right_meta(
                spans,
                Some((
                    rm.as_str(),
                    Style::default().fg(tok.fg_tertiary).bg(line_bg),
                )),
                card_w,
                line_bg,
            ));
        } else {
            out.push(pad_card_line(spans, card_w, line_bg));
        }
    };

    while idx < raw_lines.len() {
        let l = raw_lines[idx];
        let tline = l.trim();
        if tline == "</tool_result>" || tline == "<tool_result>" {
            idx += 1;
            continue;
        }

        // Fenced code blocks (```lang or ~~~lang), including unclosed live streaming fences.
        let trimmed_start = l.trim_start();
        let is_fence_delim = if in_fence {
            (fence_char == '`' && trimmed_start.starts_with("```"))
                || (fence_char == '~' && trimmed_start.starts_with("~~~"))
        } else {
            trimmed_start.starts_with("```") || trimmed_start.starts_with("~~~")
        };
        if is_fence_delim {
            let delim_ch = if trimmed_start.starts_with("~~~") {
                '~'
            } else {
                '`'
            };
            in_fence = !in_fence;
            role_glyph_pending = false;
            if in_fence {
                fence_char = delim_ch;
                let lang_tag = trimmed_start.trim_start_matches(delim_ch).trim();
                fence_lang = super::syntax::SyntaxLang::from_fence_tag(lang_tag);
                let prefix = if lang_tag.is_empty() {
                    "╭─ code ".to_string()
                } else {
                    format!("╭─ {lang_tag} ")
                };
                let fill = fence_border_w.saturating_sub(prefix.chars().count());
                let label = format!("{prefix}{}", "─".repeat(fill));
                push_padded(
                    vec![
                        Span::styled("▎ ", Style::default().fg(bar_color).bg(card_bg)),
                        Span::styled(
                            label,
                            Style::default().fg(tok.fg_tertiary).bg(tok.elevated_bg),
                        ),
                    ],
                    tok.elevated_bg,
                    &mut inline_right_meta,
                    out,
                );
            } else {
                let label = format!("╰{}", "─".repeat(fence_border_w.saturating_sub(1)));
                push_padded(
                    vec![
                        Span::styled("▎ ", Style::default().fg(bar_color).bg(card_bg)),
                        Span::styled(
                            label,
                            Style::default().fg(tok.fg_tertiary).bg(tok.elevated_bg),
                        ),
                    ],
                    tok.elevated_bg,
                    &mut inline_right_meta,
                    out,
                );
            }
            idx += 1;
            continue;
        }

        // Markdown tables: header row + separator row (+ 0 or more body rows).
        if !in_fence
            && is_markdown_table_row(l)
            && raw_lines
                .get(idx + 1)
                .is_some_and(|next| is_markdown_table_separator(next))
        {
            role_glyph_pending = false;
            let header_cells = split_table_cells(l);
            let mut body_rows: Vec<Vec<String>> = Vec::new();
            let mut j = idx + 2;
            while j < raw_lines.len() && is_markdown_table_row(raw_lines[j]) {
                body_rows.push(split_table_cells(raw_lines[j]));
                j += 1;
            }
            let ncols = header_cells
                .len()
                .max(body_rows.iter().map(Vec::len).max().unwrap_or(0))
                .max(1);
            let mut col_widths = vec![3usize; ncols];
            for (ci, cell) in header_cells.iter().enumerate() {
                col_widths[ci] = col_widths[ci].max(Span::raw(cell.as_str()).width());
            }
            for row in &body_rows {
                for (ci, cell) in row.iter().enumerate() {
                    if ci < ncols {
                        col_widths[ci] = col_widths[ci].max(Span::raw(cell.as_str()).width());
                    }
                }
            }
            // Clamp total table width to content_w
            let overhead = ncols.saturating_sub(1) * 3 + 2;
            let avail_for_cols = content_w.saturating_sub(overhead).max(ncols * 3);
            let sum_w: usize = col_widths.iter().sum();
            if sum_w > avail_for_cols {
                let per = (avail_for_cols / ncols).max(3);
                for w in &mut col_widths {
                    *w = (*w).min(per);
                }
            }

            let format_table_row = |cells: &[String], cell_style: Style| -> Vec<Span<'static>> {
                let mut spans = vec![Span::styled(
                    "▎ ",
                    Style::default().fg(bar_color).bg(card_bg),
                )];
                for ci in 0..ncols {
                    if ci > 0 {
                        spans.push(Span::styled(
                            " │ ",
                            Style::default().fg(tok.border).bg(card_bg),
                        ));
                    }
                    let raw_cell = cells.get(ci).map(String::as_str).unwrap_or("");
                    let shown = truncate_chars(raw_cell, col_widths[ci]);
                    let w = Span::raw(shown.as_str()).width();
                    spans.push(Span::styled(shown, cell_style));
                    if w < col_widths[ci] {
                        spans.push(Span::styled(
                            " ".repeat(col_widths[ci] - w),
                            Style::default().bg(card_bg),
                        ));
                    }
                }
                spans
            };

            let header_style = Style::default()
                .fg(tok.accent)
                .bg(card_bg)
                .add_modifier(Modifier::BOLD);
            push_padded(
                format_table_row(&header_cells, header_style),
                card_bg,
                &mut inline_right_meta,
                out,
            );
            let sep_rule: String = col_widths
                .iter()
                .map(|&w| "─".repeat(w))
                .collect::<Vec<_>>()
                .join("─┼─");
            push_padded(
                vec![
                    Span::styled("▎ ", Style::default().fg(bar_color).bg(card_bg)),
                    Span::styled(sep_rule, Style::default().fg(tok.border).bg(card_bg)),
                ],
                card_bg,
                &mut inline_right_meta,
                out,
            );
            for row in &body_rows {
                push_padded(
                    format_table_row(row, base_text_style),
                    card_bg,
                    &mut inline_right_meta,
                    out,
                );
            }
            idx = j;
            continue;
        }

        // Inside fenced code block: wrap and syntax-highlight without Markdown inline parsing.
        if in_fence {
            let wrapped_rows = if width > 0 {
                wrap_line_for_gutter(l, content_w.max(8))
            } else {
                vec![l.to_string()]
            };
            for row_text in wrapped_rows {
                let mut spans = vec![Span::styled(
                    "▎ ",
                    Style::default().fg(bar_color).bg(card_bg),
                )];
                let line_bg = if fence_lang == super::syntax::SyntaxLang::Diff {
                    if row_text.starts_with('+') && !row_text.starts_with("+++") {
                        spans.extend(super::syntax::highlight_code_line_for_lang(
                            fence_lang, &row_text, tok,
                        ));
                        tok.diff_add_bg
                    } else if row_text.starts_with('-') && !row_text.starts_with("---") {
                        spans.extend(super::syntax::highlight_code_line_for_lang(
                            fence_lang, &row_text, tok,
                        ));
                        tok.diff_del_bg
                    } else {
                        spans.extend(super::syntax::highlight_code_line_for_lang(
                            fence_lang, &row_text, tok,
                        ));
                        tok.elevated_bg
                    }
                } else {
                    spans.extend(super::syntax::highlight_code_line_for_lang(
                        fence_lang, &row_text, tok,
                    ));
                    tok.elevated_bg
                };
                push_padded(spans, line_bg, &mut inline_right_meta, out);
            }
            idx += 1;
            continue;
        }

        // Blockquotes: `> text`
        if let Some(quote_body) = l.trim_start().strip_prefix("> ")
            .or_else(|| (l.trim_start() == ">").then_some(""))
        {
            role_glyph_pending = false;
            let quote_style = Style::default()
                .fg(tok.fg_secondary)
                .bg(card_bg)
                .add_modifier(Modifier::ITALIC);
            let wrapped_rows = if width > 0 {
                wrap_line_for_gutter(quote_body, content_w.saturating_sub(2).max(8))
            } else {
                vec![quote_body.to_string()]
            };
            for row_text in wrapped_rows {
                let mut spans = vec![
                    Span::styled("▎ ", Style::default().fg(bar_color).bg(card_bg)),
                    Span::styled("│ ", Style::default().fg(tok.accent).bg(card_bg)),
                ];
                spans.extend(parse_inline_markdown_spans(&row_text, quote_style, code_style));
                push_padded(spans, card_bg, &mut inline_right_meta, out);
            }
            idx += 1;
            continue;
        }

        // Bullet and numbered lists
        if let Some((indent, marker, body)) = parse_list_prefix(l) {
            role_glyph_pending = false;
            let prefix_w = indent.chars().count() + marker.chars().count();
            let wrapped_rows = if width > 0 {
                wrap_line_for_gutter(body, content_w.saturating_sub(prefix_w).max(8))
            } else {
                vec![body.to_string()]
            };
            for (r_idx, row_text) in wrapped_rows.into_iter().enumerate() {
                let mut spans = vec![Span::styled(
                    "▎ ",
                    Style::default().fg(bar_color).bg(card_bg),
                )];
                if r_idx == 0 {
                    if !indent.is_empty() {
                        spans.push(Span::styled(indent.clone(), base_text_style));
                    }
                    spans.push(Span::styled(
                        marker.clone(),
                        Style::default()
                            .fg(tok.accent)
                            .bg(card_bg)
                            .add_modifier(Modifier::BOLD),
                    ));
                } else {
                    spans.push(Span::styled(" ".repeat(prefix_w), base_text_style));
                }
                spans.extend(parse_inline_markdown_spans(
                    &row_text,
                    base_text_style,
                    code_style,
                ));
                push_padded(spans, card_bg, &mut inline_right_meta, out);
            }
            idx += 1;
            continue;
        }

        // Standard paragraph or heading (`#`, `##`, `###`, `####`)
        let glyph_reserve = if role_glyph_pending { 2 } else { 0 };
        let wrap_w = content_w.saturating_sub(glyph_reserve).max(8);
        let wrapped_rows = if width > 0 {
            wrap_line_for_gutter(l, wrap_w)
        } else {
            vec![l.to_string()]
        };
        for row_text in wrapped_rows {
            let mut spans = if role_glyph_pending {
                role_glyph_pending = false;
                vec![
                    Span::styled("▎ ", Style::default().fg(bar_color).bg(card_bg)),
                    Span::styled(
                        "✦ ",
                        Style::default()
                            .fg(tok.success)
                            .bg(card_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]
            } else {
                vec![Span::styled(
                    "▎ ",
                    Style::default().fg(bar_color).bg(card_bg),
                )]
            };
            if row_text.starts_with("# ")
                || row_text.starts_with("## ")
                || row_text.starts_with("### ")
                || row_text.starts_with("#### ")
            {
                let heading_style = Style::default()
                    .fg(tok.accent)
                    .bg(card_bg)
                    .add_modifier(Modifier::BOLD);
                spans.extend(parse_inline_markdown_spans(
                    &row_text,
                    heading_style,
                    code_style,
                ));
            } else {
                spans.extend(parse_inline_markdown_spans(
                    &row_text,
                    base_text_style,
                    code_style,
                ));
            }
            push_padded(spans, card_bg, &mut inline_right_meta, out);
        }
        idx += 1;
    }
}

fn read_tool_name_if_groupable<'a>(
    item: &'a super::state::TranscriptItem,
    state: &'a TuiState,
) -> Option<&'a str> {
    if item.kind != TranscriptKind::Tool || item.inline_error.is_some() {
        return None;
    }
    if let Some(rec_idx) = item.tool_record_idx {
        if let Some(rec) = state.tool_records.get(rec_idx) {
            if rec.status == super::tool_cards::ToolCardStatus::Succeeded
                && matches!(
                    rec.name.as_str(),
                    "read_file"
                        | "read_files"
                        | "grep_search"
                        | "file_search"
                        | "repo_map"
                        | "repo_inventory"
                        | "codebase_search"
                        | "list_directory"
                )
            {
                return Some(rec.name.as_str());
            }
            return None;
        }
    }
    let text = item.text.trim();
    if !text.starts_with("▸ ") || !text.contains(" · ✓") {
        return None;
    }
    let mut parts = text.trim_start_matches("▸ ").split(" · ");
    let family = parts.next()?;
    let tool = parts.next()?;
    if matches!(family, "FILE" | "SEARCH")
        && matches!(
            tool,
            "read_file"
                | "read_files"
                | "grep_search"
                | "file_search"
                | "repo_map"
                | "repo_inventory"
                | "codebase_search"
                | "list_directory"
        )
    {
        Some(tool)
    } else {
        None
    }
}

fn truncate_left_path(path: &str, max_w: usize) -> String {
    if max_w == 0 {
        return String::new();
    }
    let chars: Vec<char> = path.chars().collect();
    if chars.len() <= max_w {
        return path.to_string();
    }
    if max_w <= 2 {
        return chars[chars.len() - max_w..].iter().collect();
    }
    let tail: String = chars[chars.len() - (max_w - 1)..].iter().collect();
    format!("…{tail}")
}

fn card_body_line(
    content_spans: Vec<Span<'static>>,
    inner_w: usize,
    bar_color: ratatui::style::Color,
    card_bg: ratatui::style::Color,
    tok: &super::theme::ThemeTokens,
) -> Line<'static> {
    let bg_margin = Style::default().bg(tok.bg);
    let fill_style = Style::default().bg(card_bg);
    let content_w: usize = content_spans.iter().map(Span::width).sum();
    let mut spans = Vec::with_capacity(content_spans.len() + 5);
    spans.push(Span::styled(" ", bg_margin));
    spans.push(Span::styled(
        "┃ ",
        Style::default().fg(bar_color).bg(card_bg),
    ));
    spans.extend(content_spans);
    if content_w < inner_w {
        spans.push(Span::styled(" ".repeat(inner_w - content_w), fill_style));
    }
    spans.push(Span::styled(" ", fill_style));
    spans.push(Span::styled(" ", bg_margin));
    Line::from(spans).style(fill_style)
}

fn card_body_line_with_right_spans(
    left_spans: Vec<Span<'static>>,
    right_spans: Vec<Span<'static>>,
    inner_w: usize,
    bar_color: ratatui::style::Color,
    card_bg: ratatui::style::Color,
    tok: &super::theme::ThemeTokens,
) -> Line<'static> {
    let left_w: usize = left_spans.iter().map(Span::width).sum();
    let right_w: usize = right_spans.iter().map(Span::width).sum();
    let mut combined = left_spans;
    if right_w > 0 && left_w + right_w + 2 <= inner_w {
        combined.push(Span::styled(
            " ".repeat(inner_w - left_w - right_w),
            Style::default().bg(card_bg),
        ));
        combined.extend(right_spans);
    }
    card_body_line(combined, inner_w, bar_color, card_bg, tok)
}

fn inner_box_top(
    inner_w: usize,
    bar_color: ratatui::style::Color,
    card_bg: ratatui::style::Color,
    tok: &super::theme::ThemeTokens,
) -> Line<'static> {
    let box_w = inner_w.max(6);
    let border_style = Style::default().fg(tok.border).bg(tok.elevated_bg);
    card_body_line(
        vec![Span::styled(
            format!("╭{}╮", "─".repeat(box_w.saturating_sub(2))),
            border_style,
        )],
        inner_w,
        bar_color,
        card_bg,
        tok,
    )
}

fn inner_box_bottom(
    inner_w: usize,
    bar_color: ratatui::style::Color,
    card_bg: ratatui::style::Color,
    tok: &super::theme::ThemeTokens,
) -> Line<'static> {
    let box_w = inner_w.max(6);
    let bot_text = format!("╰{}╯", "─".repeat(box_w.saturating_sub(2)));
    card_body_line(
        vec![Span::styled(
            bot_text,
            Style::default().fg(tok.border).bg(tok.elevated_bg),
        )],
        inner_w,
        bar_color,
        card_bg,
        tok,
    )
}

fn inner_box_row(
    content_spans: Vec<Span<'static>>,
    inner_w: usize,
    row_bg: ratatui::style::Color,
    bar_color: ratatui::style::Color,
    card_bg: ratatui::style::Color,
    tok: &super::theme::ThemeTokens,
) -> Line<'static> {
    let box_w = inner_w.max(6);
    let box_inner_w = box_w.saturating_sub(4);
    let bg_margin = Style::default().bg(tok.bg);
    let fill_row = Style::default().bg(row_bg);
    let content_w: usize = content_spans.iter().map(Span::width).sum();
    let mut spans = Vec::with_capacity(content_spans.len() + 8);
    spans.push(Span::styled(" ", bg_margin));
    spans.push(Span::styled(
        "┃ ",
        Style::default().fg(bar_color).bg(card_bg),
    ));
    spans.push(Span::styled(
        "│",
        Style::default().fg(tok.border).bg(tok.elevated_bg),
    ));
    spans.push(Span::styled(" ", fill_row));
    spans.extend(content_spans);
    if content_w < box_inner_w {
        spans.push(Span::styled(
            " ".repeat(box_inner_w - content_w),
            fill_row,
        ));
    }
    spans.push(Span::styled(" ", fill_row));
    spans.push(Span::styled(
        "│",
        Style::default().fg(tok.border).bg(tok.elevated_bg),
    ));
    spans.push(Span::styled(" ", Style::default().bg(card_bg)));
    spans.push(Span::styled(" ", bg_margin));
    Line::from(spans).style(fill_row)
}

fn highlight_shell_output_line(
    line: &str,
    tok: &super::theme::ThemeTokens,
) -> Vec<Span<'static>> {
    let bg = tok.elevated_bg;
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") {
        return vec![Span::styled(
            line.to_string(),
            Style::default()
                .fg(tok.fg_tertiary)
                .bg(bg)
                .add_modifier(Modifier::ITALIC),
        )];
    }
    if line.contains(" ... ok") {
        if let Some((before, after)) = line.split_once(" ... ok") {
            let mut spans = Vec::new();
            if let Some(rest) = before.strip_prefix("test ") {
                spans.push(Span::styled(
                    "test ".to_string(),
                    Style::default()
                        .fg(tok.accent)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ));
                spans.push(Span::styled(
                    rest.to_string(),
                    Style::default().fg(tok.sem_read).bg(bg),
                ));
            } else {
                spans.push(Span::styled(
                    before.to_string(),
                    Style::default().fg(tok.sem_read).bg(bg),
                ));
            }
            spans.push(Span::styled(
                " ... ".to_string(),
                Style::default().fg(tok.fg_tertiary).bg(bg),
            ));
            spans.push(Span::styled(
                "ok".to_string(),
                Style::default()
                    .fg(tok.success)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ));
            if !after.is_empty() {
                spans.push(Span::styled(
                    after.to_string(),
                    Style::default().fg(tok.sem_write).bg(bg),
                ));
            }
            return spans;
        }
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("error")
        || lower.starts_with("stderr:")
        || line.contains("FAILED")
    {
        return vec![Span::styled(
            line.to_string(),
            Style::default().fg(tok.error).bg(bg),
        )];
    }
    vec![Span::styled(
        line.to_string(),
        Style::default().fg(tok.fg_primary).bg(bg),
    )]
}

fn render_rich_tool_card(
    rec: &super::tool_cards::ToolRecord,
    item: &super::state::TranscriptItem,
    inner_w: usize,
    compact_cards: bool,
    tok: &super::theme::ThemeTokens,
    lines: &mut Vec<Line<'static>>,
) {
    use super::tool_cards::{family_label, ToolCardStatus, ToolFamily};

    let is_write_edit = matches!(
        rec.name.as_str(),
        "edit_file" | "write_file" | "create_file" | "apply_hunks" | "delete_file"
    );
    let is_shell = matches!(rec.family, ToolFamily::Shell | ToolFamily::Test);

    let bar_color = if rec.status == ToolCardStatus::Failed {
        tok.error
    } else if is_shell {
        tok.sem_shell
    } else if is_write_edit {
        tok.sem_write
    } else if matches!(
        rec.family,
        ToolFamily::Mcp | ToolFamily::Web | ToolFamily::Delegate
    ) {
        tok.sem_mcp
    } else {
        tok.sem_read
    };

    let fam = family_label(rec.family);
    let target_clean = rec
        .target
        .as_deref()
        .map(crate::security::scrub_secrets_unbounded)
        .unwrap_or_default();
    let box_inner_w = inner_w.saturating_sub(4).max(8);

    if is_write_edit {
        let card_bg = tok.card_bg;
        let header_title = if target_clean.is_empty() {
            rec.name.clone()
        } else {
            format!("{} · {target_clean}", rec.name)
        };
        let diff_preview = rec.inline_diff_preview(8);
        let mut meta_parts: Vec<String> = Vec::new();
        if let Some((added, deleted, _)) = &diff_preview {
            meta_parts.push(format!("+{added} / -{deleted}"));
        }
        if let Some(cp) = item.meta_right.as_deref().filter(|s| !s.is_empty()) {
            meta_parts.push(cp.to_string());
        } else if let Some(dur) = rec.compact_duration_label() {
            meta_parts.push(dur);
        }
        let right_text = meta_parts.join(" · ");
        let right_spans = if right_text.is_empty() {
            Vec::new()
        } else {
            vec![Span::styled(
                right_text.clone(),
                Style::default().fg(tok.fg_secondary).bg(card_bg),
            )]
        };

        let right_w = Span::raw(&right_text).width();
        let left_max = inner_w.saturating_sub(right_w + 4).max(12);
        lines.push(card_body_line_with_right_spans(
            vec![
                Span::styled("│ ", Style::default().fg(bar_color).bg(card_bg)),
                Span::styled(
                    truncate_chars(&header_title, left_max),
                    Style::default()
                        .fg(bar_color)
                        .bg(card_bg)
                        .add_modifier(Modifier::BOLD),
                ),
            ],
            right_spans,
            inner_w,
            bar_color,
            card_bg,
            tok,
        ));
        if !compact_cards {
            if let Some((_, _, diff_lines)) = diff_preview {
                if !diff_lines.is_empty() {
                    lines.push(inner_box_top(inner_w, bar_color, card_bg, tok));
                    for dl in diff_lines {
                        let shown = truncate_chars(&dl, box_inner_w);
                        if shown.starts_with('+') && !shown.starts_with("+++") {
                            lines.push(inner_box_row(
                                vec![Span::styled(
                                    shown,
                                    Style::default().fg(tok.success).bg(tok.diff_add_bg),
                                )],
                                inner_w,
                                tok.diff_add_bg,
                                bar_color,
                                card_bg,
                                tok,
                            ));
                        } else if shown.starts_with('-') && !shown.starts_with("---") {
                            lines.push(inner_box_row(
                                vec![Span::styled(
                                    shown,
                                    Style::default().fg(tok.error).bg(tok.diff_del_bg),
                                )],
                                inner_w,
                                tok.diff_del_bg,
                                bar_color,
                                card_bg,
                                tok,
                            ));
                        } else {
                            lines.push(inner_box_row(
                                highlight_code_line(&shown, tok),
                                inner_w,
                                tok.elevated_bg,
                                bar_color,
                                card_bg,
                                tok,
                            ));
                        }
                    }
                    lines.push(inner_box_bottom(inner_w, bar_color, card_bg, tok));
                }
            }
        }
        return;
    }

    if is_shell {
        let card_bg = tok.card_bg;
        let out_lines = rec.inline_output_preview(4);
        let header_title = if compact_cards || out_lines.is_empty() {
            if target_clean.is_empty() {
                format!("{fam} · {}", rec.name)
            } else {
                format!("{fam} · {} · {target_clean}", rec.name)
            }
        } else if target_clean.is_empty() {
            rec.name.clone()
        } else {
            format!("{} · {target_clean}", rec.name)
        };
        let dur = rec.compact_duration_label().unwrap_or_default();
        let (status_text, status_color) = match rec.status {
            ToolCardStatus::Running => ("running…".to_string(), tok.accent),
            ToolCardStatus::Interrupted => ("aborted".to_string(), tok.warning),
            ToolCardStatus::Succeeded | ToolCardStatus::Failed => {
                let code = rec.exit_code().unwrap_or(if rec.status == ToolCardStatus::Succeeded { 0 } else { 1 });
                let txt = if dur.is_empty() {
                    format!("exit {code}")
                } else {
                    format!("exit {code} · {dur}")
                };
                (txt, if code == 0 { tok.success } else { tok.error })
            }
        };
        let right_spans = vec![Span::styled(
            status_text,
            Style::default()
                .fg(status_color)
                .bg(card_bg)
                .add_modifier(Modifier::BOLD),
        )];
        let right_w: usize = right_spans.iter().map(Span::width).sum();
        let left_max = inner_w.saturating_sub(right_w + 4).max(12);
        lines.push(card_body_line_with_right_spans(
            vec![
                Span::styled("│ ", Style::default().fg(bar_color).bg(card_bg)),
                Span::styled(
                    truncate_chars(&header_title, left_max),
                    Style::default()
                        .fg(bar_color)
                        .bg(card_bg)
                        .add_modifier(Modifier::BOLD),
                ),
            ],
            right_spans,
            inner_w,
            bar_color,
            card_bg,
            tok,
        ));

        if !compact_cards && !out_lines.is_empty() {
            let (sandbox_active, sandbox_label) = crate::agent::jobs::sandbox_badge();
            let sb_tag = if sandbox_active {
                sandbox_label.replace(':', "=")
            } else {
                "sandbox=unconfined".to_string()
            };
            let comment = format!(
                "// {fam} · {sb_tag} · {}",
                if rec.status == ToolCardStatus::Succeeded {
                    "clean output"
                } else {
                    "output"
                }
            );
            lines.push(inner_box_top(inner_w, bar_color, card_bg, tok));
            lines.push(inner_box_row(
                highlight_shell_output_line(&truncate_chars(&comment, box_inner_w), tok),
                inner_w,
                tok.elevated_bg,
                bar_color,
                card_bg,
                tok,
            ));
            for ol in out_lines {
                let shown = truncate_chars(&ol, box_inner_w);
                lines.push(inner_box_row(
                    highlight_shell_output_line(&shown, tok),
                    inner_w,
                    tok.elevated_bg,
                    bar_color,
                    card_bg,
                    tok,
                ));
            }
            lines.push(inner_box_bottom(inner_w, bar_color, card_bg, tok));
        }
        return;
    }

    // Default compact tool card (single read/search, web, mcp, lsp, delegate, git)
    let card_bg = tok.elevated_bg;
    let header_title = if target_clean.is_empty() {
        format!("{fam} · {}", rec.name)
    } else {
        format!("{fam} · {} · {target_clean}", rec.name)
    };
    let glyph = match rec.status {
        ToolCardStatus::Running => "◌",
        ToolCardStatus::Succeeded => "✓",
        ToolCardStatus::Failed => "✗",
        ToolCardStatus::Interrupted => "■",
    };
    let dur = rec
        .compact_duration_label()
        .map(|d| format!("{d} · "))
        .unwrap_or_default();
    let right_label = if compact_cards {
        format!("{glyph} · {dur}^E")
    } else {
        format!("{glyph} · {dur}click to expand")
    };
    let right_spans = vec![Span::styled(
        right_label,
        Style::default().fg(tok.fg_tertiary).bg(card_bg),
    )];
    let right_w: usize = right_spans.iter().map(Span::width).sum();
    let left_max = inner_w.saturating_sub(right_w + 4).max(12);
    lines.push(card_body_line_with_right_spans(
        vec![
            Span::styled("│ ", Style::default().fg(bar_color).bg(card_bg)),
            Span::styled(
                truncate_chars(&format!("▸ {header_title}"), left_max),
                Style::default()
                    .fg(bar_color)
                    .bg(card_bg)
                    .add_modifier(Modifier::BOLD),
            ),
        ],
        right_spans,
        inner_w,
        bar_color,
        card_bg,
        tok,
    ));
    if !compact_cards {
        let preview_lines = rec.inline_output_preview(2);
        if let Some(first) = preview_lines.first() {
            if first != &target_clean {
                lines.push(card_body_line(
                    vec![Span::styled(
                        truncate_chars(first, inner_w),
                        Style::default().fg(tok.fg_secondary).bg(card_bg),
                    )],
                    inner_w,
                    bar_color,
                    card_bg,
                    tok,
                ));
            }
        }
    }
}

fn transcript_prefix_lines(state: &TuiState, width: u16) -> TranscriptRenderResult {
    let t = state.theme;
    // Card geometry: 1-col left margin + card_w + 1-col right margin = width.
    // Inside card_w: "┃ " (2) + inner_w + " " (1).
    let card_w = (width as usize).saturating_sub(2).max(8);
    let inner_w = card_w.saturating_sub(3).max(4);
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut last_error_action_line_idx = None;
    let mut item_line_ranges: Vec<(usize, usize)> = Vec::with_capacity(state.transcript.len());
    let mut tool_card_line_ranges: Vec<(usize, usize, usize)> = Vec::new();

    let tok = super::theme::ThemeTokens::for_theme(t);
    let items = &state.transcript;
    let mut idx = 0usize;
    while idx < items.len() {
        // Group 2+ consecutive succeeded read/search tool cards into a single compact exploration card.
        if read_tool_name_if_groupable(&items[idx], state).is_some() {
            let mut end = idx + 1;
            while end < items.len() && read_tool_name_if_groupable(&items[end], state).is_some() {
                end += 1;
            }
            if end - idx >= 2 {
                let group_start = lines.len();
                let mut tool_names: Vec<&str> = Vec::new();
                let mut distinct_files = std::collections::BTreeSet::new();
                let mut total_dur = std::time::Duration::ZERO;
                let mut has_dur = false;
                let mut last_rec_idx = None;
                for it in &items[idx..end] {
                    if let Some(name) = read_tool_name_if_groupable(it, state) {
                        if !tool_names.contains(&name) {
                            tool_names.push(name);
                        }
                    }
                    if let Some(ridx) = it.tool_record_idx {
                        last_rec_idx = Some(ridx);
                        if let Some(rec) = state.tool_records.get(ridx) {
                            if let Some(target) = rec.target.as_deref() {
                                if !target.is_empty() {
                                    distinct_files.insert(target);
                                }
                            }
                            if let Some(d) = rec.duration {
                                total_dur += d;
                                has_dur = true;
                            }
                        }
                    }
                }
                let count = end - idx;
                let summary = if !distinct_files.is_empty() {
                    format!(
                        "▸ Explored {} files ({})",
                        distinct_files.len(),
                        tool_names.join(", ")
                    )
                } else {
                    format!(
                        "▸ Explored {count} read/search ops ({})",
                        tool_names.join(", ")
                    )
                };
                let right_text = if has_dur {
                    format!(
                        "{} · click to expand",
                        super::tool_cards::format_compact_duration(total_dur)
                    )
                } else {
                    "click to expand".to_string()
                };
                let right_spans = vec![Span::styled(
                    right_text.clone(),
                    Style::default().fg(tok.fg_tertiary).bg(tok.elevated_bg),
                )];
                let right_w = Span::raw(&right_text).width();
                let shown = truncate_chars(&summary, inner_w.saturating_sub(right_w + 4).max(12));
                lines.push(card_body_line_with_right_spans(
                    vec![
                        Span::styled("│ ", Style::default().fg(tok.sem_read).bg(tok.elevated_bg)),
                        Span::styled(
                            shown,
                            Style::default()
                                .fg(tok.sem_read)
                                .bg(tok.elevated_bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ],
                    right_spans,
                    inner_w,
                    tok.sem_read,
                    tok.elevated_bg,
                    &tok,
                ));
                if let Some(rec_idx) = last_rec_idx {
                    tool_card_line_ranges.push((group_start, lines.len(), rec_idx));
                }
                lines.push(Line::from(""));
                let group_end = lines.len();
                item_line_ranges.push((group_start, group_end));
                for _ in (idx + 1)..end {
                    item_line_ranges.push((group_end, group_end));
                }
                idx = end;
                continue;
            }
        }

        let item = &items[idx];
        idx += 1;
        let item_start = lines.len();

        // Render rich structured tool card when linked to a ToolRecord.
        if matches!(item.kind, TranscriptKind::Tool | TranscriptKind::Error) {
            if let Some(rec_idx) = item.tool_record_idx {
                if let Some(rec) = state.tool_records.get(rec_idx) {
                    let compact_cards = width < 70;
                    render_rich_tool_card(
                        rec,
                        item,
                        inner_w,
                        compact_cards,
                        &tok,
                        &mut lines,
                    );
                    tool_card_line_ranges.push((item_start, lines.len(), rec_idx));
                    lines.push(Line::from(""));
                    item_line_ranges.push((item_start, lines.len()));
                    continue;
                }
            }
        }

        let card_bg = match item.kind {
            TranscriptKind::User => tok.user_card_bg,
            TranscriptKind::Tool => tok.elevated_bg,
            _ => tok.card_bg,
        };
        let bar_color = match item.kind {
            TranscriptKind::Error => tok.error,
            TranscriptKind::User if item.inline_error.is_some() => tok.error,
            TranscriptKind::User => tok.accent,
            TranscriptKind::Assistant => tok.success,
            TranscriptKind::Tool => {
                let lower = item.text.to_ascii_lowercase();
                if lower.contains("shell") || lower.contains("terminal") || lower.contains("test") {
                    tok.sem_shell
                } else if lower.contains("mcp")
                    || lower.contains("web")
                    || lower.contains("delegate")
                {
                    tok.sem_mcp
                } else if lower.contains("write")
                    || lower.contains("edit")
                    || lower.contains("delete")
                {
                    tok.sem_write
                } else {
                    tok.sem_read
                }
            }
            TranscriptKind::System => tok.fg_tertiary,
        };
        let text_fg = match item.kind {
            TranscriptKind::Error => tok.error,
            TranscriptKind::System => tok.fg_tertiary,
            _ => tok.fg_primary,
        };

        let meta_left = item.meta_left.clone().unwrap_or_default();
        let meta_right = item.meta_right.clone().unwrap_or_default();

        // Mockup header row for User (`│ ›   19:48`) and Assistant (`│ ✦   1.8s · 12.4k tok`),
        // or explicit meta_left row.
        match item.kind {
            TranscriptKind::User => {
                let mut left_spans = vec![
                    Span::styled("│ ", Style::default().fg(bar_color).bg(card_bg)),
                    Span::styled(
                        "›",
                        Style::default()
                            .fg(bar_color)
                            .bg(card_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                ];
                if !meta_left.is_empty() {
                    left_spans.push(Span::styled(
                        format!(" {meta_left}"),
                        Style::default().fg(tok.fg_secondary).bg(card_bg),
                    ));
                }
                let right_spans = if meta_right.is_empty() {
                    Vec::new()
                } else {
                    vec![Span::styled(
                        meta_right.clone(),
                        Style::default().fg(tok.fg_tertiary).bg(card_bg),
                    )]
                };
                lines.push(card_body_line_with_right_spans(
                    left_spans,
                    right_spans,
                    inner_w,
                    bar_color,
                    card_bg,
                    &tok,
                ));
            }
            TranscriptKind::Assistant => {
                let mut left_spans = vec![
                    Span::styled("│ ", Style::default().fg(tok.success).bg(card_bg)),
                    Span::styled(
                        "✦",
                        Style::default()
                            .fg(tok.success)
                            .bg(card_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                ];
                if !meta_left.is_empty() {
                    left_spans.push(Span::styled(
                        format!(" {meta_left}"),
                        Style::default().fg(tok.fg_secondary).bg(card_bg),
                    ));
                }
                let right_spans = if meta_right.is_empty() {
                    Vec::new()
                } else {
                    vec![Span::styled(
                        meta_right.clone(),
                        Style::default().fg(tok.fg_tertiary).bg(card_bg),
                    )]
                };
                lines.push(card_body_line_with_right_spans(
                    left_spans,
                    right_spans,
                    inner_w,
                    bar_color,
                    card_bg,
                    &tok,
                ));
            }
            _ if !meta_left.is_empty() || !meta_right.is_empty() => {
                let left_spans = if meta_left.is_empty() {
                    Vec::new()
                } else {
                    vec![Span::styled(
                        meta_left.clone(),
                        Style::default().fg(tok.fg_secondary).bg(card_bg),
                    )]
                };
                let right_spans = if meta_right.is_empty() {
                    Vec::new()
                } else {
                    vec![Span::styled(
                        meta_right.clone(),
                        Style::default().fg(tok.fg_tertiary).bg(card_bg),
                    )]
                };
                lines.push(card_body_line_with_right_spans(
                    left_spans,
                    right_spans,
                    inner_w,
                    bar_color,
                    card_bg,
                    &tok,
                ));
            }
            _ => {}
        }

        let base_text_style = Style::default().fg(text_fg).bg(card_bg);
        let skip_empty_body = matches!(item.kind, TranscriptKind::User | TranscriptKind::Assistant)
            && item.text.is_empty();
        if !skip_empty_body {
            if item.kind == TranscriptKind::Assistant {
                render_assistant_markdown_lines(
                    &item.text,
                    width,
                    card_w,
                    inner_w,
                    bar_color,
                    card_bg,
                    &tok,
                    false,
                    None,
                    &mut lines,
                );
            } else if item.kind == TranscriptKind::Error {
                let err_card = super::components::error_card::ErrorCardModel::from_message(
                    &state.provider_label,
                    &item.text,
                );
                for line in err_card.render_lines(&tok, card_bg) {
                    lines.push(pad_card_line(line.spans, card_w, card_bg));
                }
            } else {
                for raw_l in item.text.split('\n') {
                    let l = raw_l.strip_suffix('\r').unwrap_or(raw_l);
                    let wrapped_rows = if width > 0 {
                        wrap_line_for_gutter(l, inner_w)
                    } else {
                        vec![l.to_string()]
                    };
                    for row_text in wrapped_rows {
                        lines.push(card_body_line(
                            vec![Span::styled(row_text, base_text_style)],
                            inner_w,
                            bar_color,
                            card_bg,
                            &tok,
                        ));
                    }
                }
            }
        }

        if let Some(err) = &item.inline_error {
            let err_card = super::components::error_card::ErrorCardModel::from_message(
                &state.provider_label,
                &err.detail,
            );
            lines.push(card_body_line(
                vec![Span::styled(
                    "─".repeat(inner_w.min(48)),
                    Style::default().fg(tok.border).bg(card_bg),
                )],
                inner_w,
                tok.error,
                card_bg,
                &tok,
            ));
            lines.push(card_body_line(
                vec![Span::styled(
                    truncate_chars(
                        &format!("{} · {}  {}", err_card.title, err.title, err.code_or_time),
                        inner_w,
                    ),
                    Style::default()
                        .fg(tok.error)
                        .add_modifier(Modifier::BOLD)
                        .bg(card_bg),
                )],
                inner_w,
                tok.error,
                card_bg,
                &tok,
            ));
            lines.push(card_body_line(
                vec![Span::styled(
                    truncate_chars(
                        &crate::security::scrub_secrets_unbounded(&err_card.summary),
                        inner_w,
                    ),
                    Style::default().fg(tok.error).bg(card_bg),
                )],
                inner_w,
                tok.error,
                card_bg,
                &tok,
            ));
            last_error_action_line_idx = Some(lines.len());
            lines.push(card_body_line(
                vec![
                    Span::styled(
                        "[R] Retry",
                        Style::default()
                            .fg(tok.accent)
                            .add_modifier(Modifier::BOLD)
                            .bg(card_bg),
                    ),
                    Span::styled("   ", Style::default().bg(card_bg)),
                    Span::styled(
                        "[/model Switch Endpoint]",
                        Style::default().fg(tok.accent).bg(card_bg),
                    ),
                    Span::styled("   ", Style::default().bg(card_bg)),
                    Span::styled(
                        "[/doctor Diagnose]",
                        Style::default().fg(tok.accent).bg(card_bg),
                    ),
                ],
                inner_w,
                tok.error,
                card_bg,
                &tok,
            ));
        }

        lines.push(Line::from(""));
        item_line_ranges.push((item_start, lines.len()));
    }

    TranscriptRenderResult {
        lines,
        last_error_action_line_idx,
        item_line_ranges,
        tool_card_line_ranges,
    }
}

fn live_tail_lines(state: &TuiState, width: u16) -> Vec<Line<'static>> {
    let t = state.theme;
    let tok = super::theme::ThemeTokens::for_theme(t);
    let card_w = (width as usize).saturating_sub(2).max(8);
    let inner_w = card_w.saturating_sub(3).max(4);
    let mut lines: Vec<Line<'static>> = Vec::new();
    let has_live = state.busy || !state.streaming_buf.is_empty();
    if !has_live {
        return lines;
    }

    if state.busy {
        let pulse = super::animations::pulsing_running_dot(state.tick, t.ok(), t.muted());
        let active_tool = state
            .tool_records
            .iter()
            .rev()
            .find(|r| r.status == super::tool_cards::ToolCardStatus::Running);
        let status_text = if let Some(tool) = active_tool {
            let icon = super::animations::tool_execution_indicator(state.tick);
            format!(" {icon} Running {}…", tool.name)
        } else {
            let label = super::animations::thinking_status_label(state.tick, "Thinking");
            format!(" {label}")
        };
        lines.push(card_body_line(
            vec![
                pulse,
                Span::styled(
                    truncate_chars(&status_text, inner_w.saturating_sub(2).max(8)),
                    Style::default()
                        .fg(tok.accent)
                        .bg(tok.card_bg)
                        .add_modifier(Modifier::BOLD),
                ),
            ],
            inner_w,
            tok.accent,
            tok.card_bg,
            &tok,
        ));
    }

    if !state.reasoning_buf.is_empty() && state.busy {
        let single_line: String = state
            .reasoning_buf
            .chars()
            .map(|c| {
                if c == '\n' || c == '\r' || c == '\t' {
                    ' '
                } else {
                    c
                }
            })
            .collect();
        lines.push(card_body_line(
            vec![Span::styled(
                tail_chars(&single_line, inner_w.min(120)),
                Style::default().fg(tok.fg_tertiary).bg(tok.card_bg),
            )],
            inner_w,
            tok.accent,
            tok.card_bg,
            &tok,
        ));
    }

    if !state.streaming_buf.is_empty() {
        let tok = super::theme::ThemeTokens::for_theme(t);
        render_assistant_markdown_lines(
            &state.streaming_buf,
            width,
            card_w,
            inner_w,
            tok.success,
            tok.card_bg,
            &tok,
            true,
            None,
            &mut lines,
        );
    }

    lines
}

struct HeaderBarRender {
    line: Line<'static>,
    mode_span: Option<(u16, u16)>,
}

fn build_top_header_bar(
    state: &TuiState,
    width: u16,
    compact: bool,
    show_split_rail: bool,
) -> HeaderBarRender {
    let tok = super::theme::ThemeTokens::for_theme(state.theme);
    let total_w = width as usize;

    // When the right side panel is visible, Mode / Index / LSP live in the right panel
    // and Model lives in the bottom status bar, keeping the top bar clean.
    // When the right panel is hidden (narrow terminals or ^B), surface compact LSP + Mode here.
    let mut right_spans: Vec<Span<'static>> = Vec::new();
    let mut right_w = 0usize;
    let mut mode_rel: Option<(usize, usize)> = None;

    if !show_split_rail {
        if let Some(diag) = format_lsp_cockpit_badge(&state.lsp_diagnostics) {
            let diag_color = match &state.lsp_diagnostics.status {
                LspDiagnosticsStatus::ServerError { .. } => tok.error,
                LspDiagnosticsStatus::Stale => tok.warning,
                _ if state.lsp_diagnostics.error_count() > 0 => tok.error,
                _ if state.lsp_diagnostics.warning_count() > 0 => tok.warning,
                _ => tok.accent,
            };
            let label = format!(" {diag} ");
            right_w += Span::raw(&label).width() + 1;
            right_spans.push(Span::styled(
                label,
                Style::default()
                    .fg(diag_color)
                    .bg(tok.elevated_bg)
                    .add_modifier(Modifier::BOLD),
            ));
            right_spans.push(Span::styled(" ", Style::default().bg(tok.card_bg)));
        }

        let mode_upper = match state.effective_permission_profile.as_str() {
            "read-only" => "READ-ONLY",
            "autonomous" => "AUTONOMOUS",
            _ => match state.mode_label.to_ascii_lowercase().as_str() {
                "read-only" => "READ-ONLY",
                "autonomous" => "AUTONOMOUS",
                _ => "SUPERVISED",
            },
        };
        let mode_pill = match state.mode_locked_reason.as_deref() {
            Some("--yes") => format!(" {mode_upper} (--yes) "),
            Some(_) => format!(" {mode_upper} (locked) "),
            None => format!(" {mode_upper} "),
        };
        let mode_color = match mode_upper {
            "READ-ONLY" => tok.sem_read,
            "AUTONOMOUS" => tok.error,
            _ => tok.warning,
        };
        let mode_pill_bg = if matches!(
            state.theme,
            super::state::TuiTheme::Light | super::state::TuiTheme::WarmPaper
        ) {
            match mode_upper {
                "READ-ONLY" => ratatui::style::Color::Rgb(236, 254, 255),
                "AUTONOMOUS" => tok.diff_del_bg,
                _ => ratatui::style::Color::Rgb(255, 247, 237),
            }
        } else {
            tok.elevated_bg
        };
        let mode_rel_x = right_w;
        let mode_w = Span::raw(&mode_pill).width();
        right_w += mode_w;
        mode_rel = Some((mode_rel_x, mode_w));
        right_spans.push(Span::styled(
            mode_pill,
            Style::default()
                .fg(mode_color)
                .bg(mode_pill_bg)
                .add_modifier(Modifier::BOLD),
        ));
        right_spans.push(Span::styled(" ", Style::default().bg(tok.card_bg)));
        right_w += 1;
    }

    // Build left-side brand · workspace · branch within remaining budget.
    let branch = state
        .git_branch
        .clone()
        .unwrap_or_else(|| state.branch_label.clone());
    let ws_full = if let Some(ssh) = &state.ssh_info {
        let mode = if ssh.target.is_mounted() { "mounted" } else { "ssh" };
        format!("{} · {mode} · {}ms", ssh.target.display_uri, ssh.latency_ms)
    } else if compact {
        state.workspace_label.clone()
    } else {
        state.workspace.display().to_string()
    };

    let left_budget = total_w.saturating_sub(right_w + 2);
    let prefix_brand = " champ";
    let brand_w = Span::raw(prefix_brand).width();
    let branch_suffix = format!(" · {branch}");
    let branch_w = Span::raw(&branch_suffix).width();

    let mut spans = vec![Span::styled(
        prefix_brand,
        Style::default()
            .fg(tok.fg_primary)
            .bg(tok.card_bg)
            .add_modifier(Modifier::BOLD),
    )];
    let mut left_w = brand_w;

    if left_budget > brand_w + branch_w + 6 {
        let path_budget = left_budget.saturating_sub(brand_w + branch_w + 3);
        let ws_shown = if state.ssh_info.is_some() {
            truncate_chars(&ws_full, path_budget)
        } else {
            truncate_left_path(&ws_full, path_budget)
        };
        let sep = " · ";
        left_w += Span::raw(sep).width() + Span::raw(&ws_shown).width() + branch_w;
        spans.push(Span::styled(
            sep,
            Style::default().fg(tok.fg_tertiary).bg(tok.card_bg),
        ));
        spans.push(Span::styled(
            ws_shown,
            Style::default().fg(tok.fg_secondary).bg(tok.card_bg),
        ));
        spans.push(Span::styled(
            branch_suffix,
            Style::default().fg(tok.fg_secondary).bg(tok.card_bg),
        ));
    } else if left_budget > brand_w + 4 {
        let short = truncate_chars(
            &format!(" · {} · {branch}", state.workspace_label),
            left_budget.saturating_sub(brand_w),
        );
        left_w += Span::raw(&short).width();
        spans.push(Span::styled(
            short,
            Style::default().fg(tok.fg_secondary).bg(tok.card_bg),
        ));
    }

    let gap = total_w.saturating_sub(left_w + right_w);
    let right_start = left_w + gap;
    if gap > 0 {
        spans.push(Span::styled(
            " ".repeat(gap),
            Style::default().bg(tok.card_bg),
        ));
    }
    spans.extend(right_spans);

    HeaderBarRender {
        line: Line::from(spans).style(Style::default().bg(tok.card_bg)),
        mode_span: mode_rel.map(|(rx, rw)| ((right_start + rx) as u16, rw as u16)),
    }
}

struct ComposerTopRender {
    line: Line<'static>,
    model_span: (u16, u16),
    health_span: (u16, u16),
    sandbox_span: (u16, u16),
}

fn composer_top_render(
    state: &TuiState,
    width: u16,
    compact: bool,
    show_split_rail: bool,
) -> ComposerTopRender {
    let t = state.theme;
    let tok = super::theme::ThemeTokens::for_theme(t);
    let total_w = width as usize;

    let keycap = |label: &'static str| {
        Span::styled(
            format!(" {label} "),
            Style::default()
                .fg(tok.keycap_fg)
                .bg(tok.keycap_bg)
                .add_modifier(Modifier::BOLD),
        )
    };
    let hint_text = |label: &'static str| {
        Span::styled(label, Style::default().fg(tok.fg_tertiary).bg(tok.card_bg))
    };

    let right_spans: Vec<Span<'static>> = if compact {
        vec![
            keycap("Enter"),
            hint_text(" send "),
            keycap("^P"),
            hint_text(" actions "),
        ]
    } else if width >= 120 {
        vec![
            keycap("Enter"),
            hint_text(" send · "),
            keycap("^P"),
            hint_text(" commands · "),
            keycap("Shift+Tab"),
            hint_text(" mode "),
        ]
    } else {
        vec![
            keycap("Enter"),
            hint_text(" send · "),
            keycap("^P"),
            hint_text(" actions · "),
            keycap("/help"),
            hint_text(" "),
        ]
    };
    let right_w: usize = right_spans.iter().map(Span::width).sum();

    let ctx_pct = state
        .tokens_est
        .saturating_mul(100)
        .checked_div(state.context_window.max(1))
        .unwrap_or(0)
        .min(100);
    let (ctx_color, _) = context_level(ctx_pct, &tok);
    let ctx_filled = (ctx_pct * 5).div_ceil(100).min(5);
    let ctx_bar: String = (0..5)
        .map(|i| if i < ctx_filled { '▰' } else { '▱' })
        .collect();

    let health_label = match state.doctor_dot.as_str() {
        "ok" => {
            if let Some(ms) = state.health_latency_ms {
                if ms == 0 {
                    "● Healthy (<1ms)".to_string()
                } else {
                    format!("● Healthy ({ms}ms)")
                }
            } else {
                "● Healthy".to_string()
            }
        }
        "checking" => "◌ Checking…".to_string(),
        "down" | "fail" => "● Down".to_string(),
        other => format!("● {other}"),
    };
    let health_color = match state.doctor_dot.as_str() {
        "ok" => tok.success,
        "checking" => tok.fg_tertiary,
        "down" | "fail" => tok.error,
        _ => tok.warning,
    };
    let (sandbox_active, sandbox_label) = crate::agent::jobs::sandbox_badge();
    let sandbox_color = if sandbox_active {
        tok.fg_secondary
    } else {
        tok.warning
    };

    let clean_model = super::state::format_model_display_name(&state.model_label);
    let model_text = if (state.provider_label == "openai-compatible" && clean_model.contains('/'))
        || state.provider_label.is_empty()
    {
        clean_model
    } else {
        format!("{}/{clean_model}", state.provider_label)
    };

    let mut left_spans: Vec<Span<'static>> = vec![Span::styled(" ", Style::default().bg(tok.card_bg))];
    let mut left_w = 1usize;
    let health_start: u16;
    let health_w: u16;
    let sandbox_start: u16;
    let sandbox_w: u16;

    if state.busy {
        let spinner = super::animations::tool_execution_indicator(state.tick);
        let active_tool = state
            .tool_records
            .iter()
            .rev()
            .find(|r| r.status == super::tool_cards::ToolCardStatus::Running);
        let elapsed_part = state
            .turn_started_at
            .map(|t0| format!(" · {}", super::tool_cards::format_compact_duration(t0.elapsed())))
            .unwrap_or_default();
        let tok_part = if state.tokens_est > 0 {
            format!(" · {} tok", format_compact_tokens(state.tokens_est))
        } else {
            String::new()
        };
        let activity = if let Some(tool) = active_tool {
            format!("{spinner} running {}{elapsed_part}{tok_part}", tool.name)
        } else {
            format!("{spinner} thinking…{elapsed_part}{tok_part}")
        };
        health_start = left_w as u16;
        health_w = Span::raw(&activity).width() as u16;
        left_w += health_w as usize;
        left_spans.push(Span::styled(
            activity,
            Style::default().fg(tok.accent).bg(tok.card_bg),
        ));
        sandbox_start = left_w as u16;
        sandbox_w = 0;
    } else {
        health_start = left_w as u16;
        health_w = Span::raw(&health_label).width() as u16;
        left_w += health_w as usize;
        left_spans.push(Span::styled(
            health_label,
            Style::default().fg(health_color).bg(tok.card_bg),
        ));
        left_spans.push(Span::styled(
            " · ",
            Style::default().fg(tok.fg_tertiary).bg(tok.card_bg),
        ));
        left_w += 3;
        sandbox_start = left_w as u16;
        sandbox_w = Span::raw(sandbox_label).width() as u16;
        left_w += sandbox_w as usize;
        left_spans.push(Span::styled(
            sandbox_label,
            Style::default()
                .fg(sandbox_color)
                .bg(tok.card_bg)
                .add_modifier(Modifier::BOLD),
        ));
    }

    if !show_split_rail {
        let ctx_text = if compact {
            format!(" · ctx {ctx_pct}%")
        } else {
            format!(" · ctx {ctx_bar} {ctx_pct}%")
        };
        left_w += Span::raw(&ctx_text).width();
        left_spans.push(Span::styled(
            ctx_text,
            Style::default().fg(ctx_color).bg(tok.card_bg),
        ));
    }

    // Render active model pill right where the old /theme hint lived (clickable to switch models).
    let remaining_for_model = total_w.saturating_sub(left_w + right_w + 6);
    let max_model_w = if compact {
        16.min(remaining_for_model.max(10))
    } else {
        38.min(remaining_for_model.max(16))
    };
    let model_shown = truncate_chars(&model_text, max_model_w);
    let model_pill = format!(" {model_shown} ");
    left_spans.push(Span::styled(
        " · ",
        Style::default().fg(tok.fg_tertiary).bg(tok.card_bg),
    ));
    left_w += 3;
    let model_start = left_w as u16;
    let model_w = Span::raw(&model_pill).width() as u16;
    left_w += model_w as usize;
    left_spans.push(Span::styled(
        model_pill,
        Style::default()
            .fg(tok.fg_primary)
            .bg(tok.elevated_bg)
            .add_modifier(Modifier::BOLD),
    ));

    if let Some((_, ref next_target)) = state.pending_model_switch {
        let next_name = super::state::format_model_display_name(
            next_target
                .split_once('/')
                .map(|(_, r)| r)
                .unwrap_or(next_target),
        );
        let sw = format!(" → {}", truncate_chars(&next_name, 16));
        left_w += Span::raw(&sw).width();
        left_spans.push(Span::styled(
            sw,
            Style::default()
                .fg(tok.accent)
                .bg(tok.card_bg)
                .add_modifier(Modifier::BOLD),
        ));
    }

    if !state.queued_prompts.is_empty() {
        let q = format!(" · queued: {}", state.queued_prompts.len());
        left_w += Span::raw(&q).width();
        left_spans.push(Span::styled(
            q,
            Style::default()
                .fg(tok.warning)
                .bg(tok.card_bg)
                .add_modifier(Modifier::BOLD),
        ));
    }

    let gap = total_w.saturating_sub(left_w + right_w);
    if gap > 0 {
        left_spans.push(Span::styled(
            " ".repeat(gap),
            Style::default().bg(tok.card_bg),
        ));
        left_spans.extend(right_spans);
    }

    ComposerTopRender {
        line: Line::from(left_spans).style(Style::default().bg(tok.card_bg)),
        model_span: (model_start, model_w),
        health_span: (health_start, health_w),
        sandbox_span: (sandbox_start, sandbox_w),
    }
}

fn record_rail_click_regions(
    state: &mut TuiState,
    rail_rect: Rect,
    row_map: &[(usize, ActiveInspector)],
) {
    for &(line_idx, inspector) in row_map {
        let y = rail_rect.y.saturating_add(line_idx as u16);
        if y < rail_rect.bottom() {
            state.click_regions.rail_rows.push((
                Rect {
                    x: rail_rect.x,
                    y,
                    width: rail_rect.width,
                    height: 1,
                },
                inspector,
            ));
        }
    }
}

pub fn draw_v8_layout(f: &mut Frame, state: &mut TuiState) {
    let t = state.theme;
    let tok = super::theme::ThemeTokens::for_theme(t);
    let area = f.area();
    f.render_widget(
        Block::default().style(Style::default().bg(tok.bg).fg(tok.fg_primary)),
        area,
    );

    state.last_term_width = area.width;
    state.click_regions = Default::default();
    state.input_inner_rect = None;
    state.refresh_background_job_attention();

    if area.width < 60 || area.height < 16 {
        let message = format!(
            "Terminal too small (need 60x16). Current: {}x{}. Resize the terminal to continue.",
            area.width, area.height
        );
        f.render_widget(
            Paragraph::new(message)
                .style(Style::default().bg(t.bg()).fg(t.fg()))
                .wrap(Wrap { trim: true }),
            area,
        );
        return;
    }

    let compact = area.width < 80;
    let short_height = area.height <= 18;
    let show_split_rail = state.should_show_context_rail(area.width);
    let show_overlay_drawer = area.width < 100 && state.rail_overlay_open;
    let show_attention =
        state.attention_reason.is_some() && !show_split_rail && !show_overlay_drawer;

    let job_count = state.active_job_count();
    let tray_rows = if job_count == 0 {
        0
    } else {
        (job_count.min(2) as u16) + if job_count > 2 { 1 } else { 0 } + 1
    };

    let visual_rows = super::state::wrap_input_rows(&state.input, area.width as usize);
    let max_input_rows = 6usize.min(area.height.saturating_sub(10).max(1) as usize);
    let input_rows = visual_rows.len().clamp(1, max_input_rows) as u16;
    let header_height: u16 = if short_height { 1 } else { 2 };
    let divider_rows: u16 = if short_height { 0 } else { 1 };
    // Composer band = optional hairline divider + 1 status/keycaps row + (top border + input_rows + bottom border)
    let composer_height = divider_rows + 1 + input_rows + 2;

    let mut constraints = vec![Constraint::Length(header_height), Constraint::Min(4)];
    if show_attention {
        constraints.push(Constraint::Length(2));
    }
    if tray_rows > 0 {
        constraints.push(Constraint::Length(tray_rows));
    }
    constraints.push(Constraint::Length(composer_height));

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);

    let mut idx = 0;
    let header_area = chunks[idx];
    idx += 1;
    let main_area = chunks[idx];
    idx += 1;
    let attention_area = if show_attention {
        let a = chunks[idx];
        idx += 1;
        Some(a)
    } else {
        None
    };
    let tray_area = if tray_rows > 0 {
        let a = chunks[idx];
        idx += 1;
        Some(a)
    } else {
        None
    };
    let composer_area = chunks[idx];

    // Render top header bar (row 0 = brand · workspace · branch, row 1 = hairline).
    let header = build_top_header_bar(state, header_area.width, compact, show_split_rail);
    let header_row = Rect::new(header_area.x, header_area.y, header_area.width, 1);
    if let Some((mode_x, mode_w)) = header.mode_span {
        state.click_regions.composer_mode = Some(Rect::new(
            header_row.x.saturating_add(mode_x),
            header_row.y,
            mode_w,
            1,
        ));
    }
    f.render_widget(
        Paragraph::new(header.line).style(Style::default().bg(tok.card_bg).fg(tok.fg_primary)),
        header_row,
    );
    let rail_width = if area.width >= 120 { 34 } else { 30 };
    let (chat_area, rail_area) = if show_split_rail {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(68), Constraint::Length(rail_width)])
            .split(main_area);
        (cols[0], Some(cols[1]))
    } else {
        (main_area, None)
    };
    let rail_sep_col = rail_area.map(|r| r.x.saturating_sub(area.x) as usize);

    let horizontal_rule = |w: usize, junction: Option<(usize, char)>, bg: ratatui::style::Color| {
        let text = if let Some((col, ch)) = junction {
            if col < w {
                format!("{}{ch}{}", "─".repeat(col), "─".repeat(w - col - 1))
            } else {
                "─".repeat(w)
            }
        } else {
            "─".repeat(w)
        };
        Line::from(Span::styled(text, Style::default().fg(tok.border).bg(bg)))
    };

    if header_area.height >= 2 {
        let header_sep = Rect::new(
            header_area.x,
            header_area.y.saturating_add(1),
            header_area.width,
            1,
        );
        f.render_widget(
            Paragraph::new(horizontal_rule(
                header_sep.width as usize,
                rail_sep_col.map(|c| (c, '┬')),
                tok.bg,
            )),
            header_sep,
        );
    }

    if state.active_inspector != ActiveInspector::Chat {
        let title = match state.active_inspector {
            ActiveInspector::Jobs => "Jobs",
            ActiveInspector::Diffs => "Diffs · ↑/↓ scroll · [/] file · s split",
            ActiveInspector::Plan => "Plan",
            ActiveInspector::Mcp => "MCP",
            ActiveInspector::Lsp => "LSP",
            ActiveInspector::Chat => "Chat",
        };
        let header_h = chat_area.height.min(2);
        let header_rect = Rect {
            x: chat_area.x,
            y: chat_area.y,
            width: chat_area.width,
            height: header_h,
        };
        state.click_regions.inspector_back_btn = Some(Rect {
            height: 1,
            ..header_rect
        });
        let bar = Paragraph::new(Line::from(vec![
            Span::styled("← Esc Back to Chat · ", Style::default().fg(t.muted())),
            Span::styled(
                title,
                Style::default().fg(t.accent()).add_modifier(Modifier::BOLD),
            ),
        ]))
        .block(
            Block::default()
                .borders(Borders::BOTTOM)
                .border_style(Style::default().fg(t.hairline()))
                .style(Style::default().bg(t.bg()).fg(t.fg())),
        );
        f.render_widget(bar, header_rect);

        let body_area = Rect {
            y: chat_area.y.saturating_add(header_h),
            height: chat_area.height.saturating_sub(header_h),
            ..chat_area
        };
        if state.active_inspector == ActiveInspector::Lsp {
            let lines = lsp_inspector_lines(state);
            f.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .style(Style::default().bg(t.bg()).fg(t.fg())),
                body_area,
            );
        } else if state.active_inspector == ActiveInspector::Diffs {
            use super::components::diff_view::DiffViewComponent;
            use super::components::TuiComponent;
            let files = state.diff_inspector_files();
            if files.is_empty() {
                let empty_view = DiffViewComponent::new("Diffs", "(no changed files)")
                    .with_scroll(state.diff_inspector_scroll)
                    .with_side_by_side(state.diff_inspector_side_by_side);
                empty_view.render(f, body_area, &tok);
            } else {
                let sel_idx = state
                    .diff_inspector_selected
                    .min(files.len().saturating_sub(1));
                state.diff_inspector_selected = sel_idx;
                let selected_file = &files[sel_idx];
                let diff_text = state
                    .resolve_diff_for_file(selected_file)
                    .unwrap_or_else(|| format!("--- a/{selected_file}\n+++ b/{selected_file}\n(no textual diff available)"));
                let diff_title = format!("{selected_file} [{}/{}]", sel_idx + 1, files.len());
                let diff_view = DiffViewComponent::new(diff_title, diff_text)
                    .with_scroll(state.diff_inspector_scroll)
                    .with_side_by_side(state.diff_inspector_side_by_side);
                if files.len() > 1 && body_area.width >= 76 {
                    let panes = Layout::default()
                        .direction(Direction::Horizontal)
                        .constraints([Constraint::Length(26), Constraint::Min(40)])
                        .split(body_area);
                    let list_lines: Vec<Line<'static>> = files
                        .iter()
                        .enumerate()
                        .map(|(i, path)| {
                            let marker = if i == sel_idx { "▶ " } else { "  " };
                            let style = if i == sel_idx {
                                Style::default()
                                    .fg(tok.accent)
                                    .bg(tok.selected_bg)
                                    .add_modifier(Modifier::BOLD)
                            } else {
                                Style::default().fg(tok.fg_primary).bg(tok.card_bg)
                            };
                            Line::from(Span::styled(
                                format!("{marker}{}", truncate_chars(path, 22)),
                                style,
                            ))
                        })
                        .collect();
                    let file_list = Paragraph::new(list_lines).block(
                        Block::default()
                            .title(format!(" Changed ({}) ", files.len()))
                            .borders(Borders::ALL)
                            .border_style(Style::default().fg(tok.border))
                            .style(Style::default().bg(tok.card_bg)),
                    );
                    f.render_widget(file_list, panes[0]);
                    diff_view.render(f, panes[1], &tok);
                } else {
                    diff_view.render(f, body_area, &tok);
                }
            }
        } else {
            let body = match state.active_inspector {
                ActiveInspector::Jobs => {
                    let rows = job_rows(&state.workspace);
                    if rows.is_empty() {
                        "(no background jobs)".into()
                    } else {
                        rows.join("\n")
                    }
                }
                ActiveInspector::Plan => {
                    if state.plan_items.is_empty() {
                        "(no active plan)".into()
                    } else {
                        state
                            .plan_items
                            .iter()
                            .map(|p| format!("[{}] {}", p.status, p.content))
                            .collect::<Vec<_>>()
                            .join("\n")
                    }
                }
                ActiveInspector::Mcp => {
                    if state.mcp_details.is_empty() {
                        format!("MCP: {}", state.mcp_summary)
                    } else {
                        state.mcp_details.join("\n")
                    }
                }
                ActiveInspector::Diffs | ActiveInspector::Lsp | ActiveInspector::Chat => {
                    String::new()
                }
            };
            f.render_widget(
                Paragraph::new(body)
                    .wrap(Wrap { trim: false })
                    .style(Style::default().bg(t.bg()).fg(t.fg())),
                body_area,
            );
        }
    } else {
        state.last_chat_area = Some(chat_area);
        let inner_w = chat_area.width;
        let inner_h = chat_area.height as usize;
        let layout = compute_transcript_layout(state, inner_w);
        let max_scroll = layout
            .total_visual_lines
            .saturating_sub(inner_h)
            .min(u16::MAX as usize) as u16;

        let scroll_top = if state.scroll_from_bottom == 0 || max_scroll == 0 {
            state.jump_to_bottom();
            max_scroll
        } else if let Some(anchor) = state
            .scroll_anchor
            .filter(|_| state.scroll_from_bottom == state.last_synced_scroll_from_bottom)
        {
            let resolved = scroll_top_from_anchor(&layout, anchor, max_scroll as usize) as u16;
            let new_sfb = max_scroll.saturating_sub(resolved);
            if new_sfb == 0 {
                state.jump_to_bottom();
            } else {
                state.scroll_from_bottom = new_sfb;
                state.last_synced_scroll_from_bottom = new_sfb;
            }
            resolved
        } else {
            let clamped = state.scroll_from_bottom.min(max_scroll);
            let resolved = max_scroll.saturating_sub(clamped);
            let new_sfb = max_scroll.saturating_sub(resolved);
            if new_sfb == 0 {
                state.jump_to_bottom();
            } else {
                state.scroll_from_bottom = new_sfb;
                state.last_synced_scroll_from_bottom = new_sfb;
                state.scroll_anchor = Some(anchor_from_scroll_top(&layout, resolved as usize));
            }
            resolved
        };

        let visible_items = visible_item_range(
            &layout.item_visual_starts,
            &layout.item_visual_heights,
            scroll_top as usize,
            inner_h,
            2,
        );
        let (line_start, mut line_end, window_visual_start) =
            if visible_items.start < visible_items.end {
                (
                    layout.item_line_ranges[visible_items.start].0,
                    layout.item_line_ranges[visible_items.end - 1].1,
                    layout.item_visual_starts[visible_items.start],
                )
            } else {
                let tail_start = layout
                    .item_line_ranges
                    .last()
                    .map(|&(_, end)| end)
                    .unwrap_or(0);
                (tail_start, layout.lines.len(), layout.transcript_visual_total)
            };
        if scroll_top as usize + inner_h + 2 >= layout.transcript_visual_total {
            line_end = layout.lines.len();
        }
        let window_scroll = (scroll_top as usize).saturating_sub(window_visual_start) as u16;

        if let Some(action_idx) = layout.last_error_action_line_idx {
            if (line_start..line_end).contains(&action_idx) {
                let rows_before = window_visual_start
                    .saturating_add(wrapped_line_count(
                        &layout.lines[line_start..action_idx],
                        inner_w,
                    )) as u16;
                if rows_before >= scroll_top {
                    let rel_y = rows_before - scroll_top;
                    if rel_y < chat_area.height {
                        let y = chat_area.y + rel_y;
                        let x0 = chat_area.x.saturating_add(3);
                        state.click_regions.retry_last_btn = Some(Rect::new(x0, y, 9, 1));
                        state.click_regions.switch_endpoint_btn =
                            Some(Rect::new(x0.saturating_add(12), y, 24, 1));
                        state.click_regions.diagnose_btn =
                            Some(Rect::new(x0.saturating_add(39), y, 18, 1));
                    }
                }
            }
        }

        // Register clickable regions for visible tool cards (click to expand).
        for &(tc_start, tc_end, rec_idx) in layout.tool_card_line_ranges.iter() {
            if tc_end <= line_start || tc_start >= line_end {
                continue;
            }
            let clamped_start = tc_start.max(line_start);
            let clamped_end = tc_end.min(line_end);
            let row_start = window_visual_start
                .saturating_add(wrapped_line_count(
                    &layout.lines[line_start..clamped_start],
                    inner_w,
                ));
            let row_height = wrapped_line_count(&layout.lines[clamped_start..clamped_end], inner_w);
            let vis_start = row_start.max(scroll_top as usize);
            let vis_end = (row_start + row_height).min(scroll_top as usize + inner_h);
            if vis_end > vis_start {
                let rel_y = (vis_start - scroll_top as usize) as u16;
                let h = (vis_end - vis_start) as u16;
                state.click_regions.tool_card_rows.push((
                    Rect::new(
                        chat_area.x.saturating_add(1),
                        chat_area.y.saturating_add(rel_y),
                        chat_area.width.saturating_sub(2),
                        h,
                    ),
                    rec_idx,
                ));
            }
        }

        let mut visible_slice = layout.lines[line_start..line_end].to_vec();
        if scroll_top as usize + inner_h + 2 >= layout.transcript_visual_total {
            visible_slice.extend(layout.tail_lines.iter().cloned());
        }
        let transcript = Paragraph::new(visible_slice)
            .wrap(Wrap { trim: false })
            .scroll((window_scroll, 0))
            .style(Style::default().bg(tok.bg).fg(tok.fg_primary));
        f.render_widget(transcript, chat_area);

        if let Some(child) = state
            .expanded_delegated_agent
            .as_ref()
            .and_then(|id| state.delegated_agents.get(id))
        {
            let status = match child.status {
                super::state::DelegatedAgentStatus::Starting => "starting",
                super::state::DelegatedAgentStatus::Running => "running",
                super::state::DelegatedAgentStatus::Succeeded => "succeeded",
                super::state::DelegatedAgentStatus::Failed => "failed",
                super::state::DelegatedAgentStatus::Cancelled => "cancelled",
            };
            let mut details = vec![
                Line::from(format!("{} · {}", child.role, status)),
                Line::from(child.task.clone()),
            ];
            details.extend(
                child
                    .activity
                    .iter()
                    .map(|activity| Line::from(format!("• {activity}"))),
            );
            let inner_panel_w = chat_area.width.saturating_sub(2).max(1);
            let wrapped_h = wrapped_line_count(&details, inner_panel_w);
            let panel_h = (wrapped_h.saturating_add(2) as u16)
                .min(chat_area.height)
                .max(1);
            let inner_panel_h = panel_h.saturating_sub(2) as usize;
            let panel_scroll = wrapped_h.saturating_sub(inner_panel_h) as u16;
            let panel = Rect::new(
                chat_area.x,
                chat_area.y + chat_area.height.saturating_sub(panel_h),
                chat_area.width,
                panel_h,
            );
            f.render_widget(Clear, panel);
            f.render_widget(
                Paragraph::new(details)
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .title(" Delegated Agent · Esc close ")
                            .border_style(Style::default().fg(t.accent()))
                            .style(Style::default().bg(t.llm_card_bg()).fg(t.fg())),
                    )
                    .wrap(Wrap { trim: true })
                    .scroll((panel_scroll, 0))
                    .style(Style::default().bg(t.llm_card_bg()).fg(t.fg())),
                panel,
            );
        }

        if state.scroll_from_bottom > 0
            && state.unseen_new_items > 0
            && chat_area.height >= 2
            && chat_area.width >= 16
        {
            let label = if state.unseen_new_items == 1 {
                " ↓ 1 new message (End) ".to_string()
            } else {
                format!(" ↓ {} new messages (End) ", state.unseen_new_items)
            };
            let pill_w = (label.chars().count() as u16).min(chat_area.width);
            let pill_x = chat_area.x + chat_area.width.saturating_sub(pill_w + 1);
            let pill_y = chat_area.y + chat_area.height.saturating_sub(1);
            let pill_rect = Rect::new(pill_x, pill_y, pill_w, 1);
            state.click_regions.jump_to_latest_btn = Some(pill_rect);
            f.render_widget(Clear, pill_rect);
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    label,
                    Style::default()
                        .fg(t.bg())
                        .bg(t.accent())
                        .add_modifier(Modifier::BOLD),
                ))),
                pill_rect,
            );
        }
    }

    if let Some(ra) = rail_area {
        render_context_rail(f, state, ra, tok.card_bg);
    } else if show_overlay_drawer {
        let w = area.width.min(34);
        let drawer = Rect {
            x: area.x + area.width.saturating_sub(w),
            y: main_area.y,
            width: w,
            height: main_area.height,
        };
        f.render_widget(Clear, drawer);
        render_context_rail(f, state, drawer, tok.elevated_bg);
    }

    if let Some(att) = attention_area {
        if let Some(reason) = &state.attention_reason {
            let summary_max = (att.width as usize).saturating_sub(48).max(16);
            let prefix = format!(
                "▲ Attention: {} · Skills {} · Index {}   ",
                truncate_chars(reason, summary_max),
                state.available_skills.len(),
                truncate_chars(&state.index_label, 14)
            );
            let btn_ctx = "[^B Context]";
            let btn_doc = "[/doctor]";
            let prefix_w = Span::raw(&prefix).width() as u16;
            let ctx_w = btn_ctx.len() as u16;
            let doc_w = btn_doc.len() as u16;
            let text_y = att.y.saturating_add(1).min(att.bottom().saturating_sub(1));
            state.click_regions.attention_drawer_btn =
                Some(Rect::new(att.x.saturating_add(prefix_w), text_y, ctx_w, 1));
            state.click_regions.attention_doctor_btn = Some(Rect::new(
                att.x.saturating_add(prefix_w + ctx_w + 1),
                text_y,
                doc_w,
                1,
            ));

            let att_line = Line::from(vec![
                Span::styled(prefix, Style::default().fg(t.warn())),
                Span::styled(btn_ctx, Style::default().fg(t.accent())),
                Span::raw(" "),
                Span::styled(btn_doc, Style::default().fg(t.accent())),
            ]);
            f.render_widget(
                Paragraph::new(att_line).block(
                    Block::default()
                        .borders(Borders::TOP)
                        .border_style(Style::default().fg(tok.border))
                        .style(Style::default().bg(tok.card_bg).fg(tok.fg_primary)),
                ),
                att,
            );
        }
    }

    if let Some(tray) = tray_area {
        let jobs = crate::agent::jobs::JobManager::global()
            .list(Some(&state.workspace))
            .into_iter()
            .filter(|j| crate::agent::jobs::is_job_active(&j.status))
            .collect::<Vec<_>>();
        let mut tray_lines = Vec::new();
        tray_lines.push(Line::from(vec![Span::styled(
            format!(
                "Background jobs ({} active / {} max)",
                jobs.len(),
                crate::agent::wall_clock::max_active_jobs()
            ),
            Style::default().fg(t.muted()),
        )]));
        for j in jobs.iter().take(2) {
            let line = crate::agent::jobs::format_job_line(j);
            tray_lines.push(Line::from(vec![
                Span::styled("● ", Style::default().fg(t.accent())),
                Span::styled(truncate_chars(&line, 96), Style::default().fg(t.fg())),
            ]));
        }
        if jobs.len() > 2 {
            tray_lines.push(Line::from(Span::styled(
                format!("↓ {} more · ^J inspect   /tasks", jobs.len() - 2),
                Style::default().fg(t.muted()),
            )));
        }
        f.render_widget(
            Paragraph::new(tray_lines).block(
                Block::default()
                    .borders(Borders::TOP)
                    .border_style(Style::default().fg(tok.border))
                    .style(Style::default().bg(tok.card_bg).fg(tok.fg_primary)),
            ),
            tray,
        );
    }

    let comp_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(divider_rows),
            Constraint::Length(1),
            Constraint::Length(input_rows + 2),
        ])
        .split(composer_area);

    if divider_rows > 0 {
        f.render_widget(
            Paragraph::new(horizontal_rule(
                comp_chunks[0].width as usize,
                rail_sep_col.map(|c| (c, '┴')),
                tok.card_bg,
            )),
            comp_chunks[0],
        );
    }

    let top = composer_top_render(state, comp_chunks[1].width, compact, show_split_rail);
    let top_text_y = comp_chunks[1].y;
    state.click_regions.composer_model = Some(Rect::new(
        comp_chunks[1].x.saturating_add(top.model_span.0),
        top_text_y,
        top.model_span.1,
        1,
    ));
    state.click_regions.composer_health = Some(Rect::new(
        comp_chunks[1].x.saturating_add(top.health_span.0),
        top_text_y,
        top.health_span.1,
        1,
    ));
    if top.sandbox_span.1 > 0 {
        state.click_regions.composer_sandbox = Some(Rect::new(
            comp_chunks[1].x.saturating_add(top.sandbox_span.0),
            top_text_y,
            top.sandbox_span.1,
            1,
        ));
    }

    f.render_widget(
        Paragraph::new(top.line).style(Style::default().bg(tok.card_bg).fg(tok.fg_primary)),
        comp_chunks[1],
    );

    let visible = input_rows as usize;
    let (cur_row, _) =
        super::state::cursor_visual_pos(&visual_rows, &state.input, state.cursor_pos);
    let max_scroll = visual_rows.len().saturating_sub(visible);
    let mut scroll = state.input_scroll.min(max_scroll);
    if cur_row < scroll {
        scroll = cur_row;
    } else if cur_row >= scroll + visible {
        scroll = cur_row + 1 - visible;
    }
    state.input_scroll = scroll;

    let composer_border_color = if state.modal != OverlayModal::None
        || state.pending_approval.is_some()
        || state.pending_question.is_some()
    {
        t.hairline()
    } else if state.mode_label.eq_ignore_ascii_case("autonomous") {
        t.warn()
    } else {
        t.accent()
    };
    f.render_widget(
        Block::default().style(Style::default().bg(tok.card_bg).fg(tok.fg_primary)),
        comp_chunks[2],
    );
    let input_box_rect = if comp_chunks[2].width > 4 {
        Rect::new(
            comp_chunks[2].x.saturating_add(1),
            comp_chunks[2].y,
            comp_chunks[2].width.saturating_sub(2),
            comp_chunks[2].height,
        )
    } else {
        comp_chunks[2]
    };
    let mut input_block = Block::default()
        .borders(Borders::ALL)
        .border_type(ratatui::widgets::BorderType::Rounded)
        .border_style(Style::default().fg(composer_border_color))
        .style(Style::default().bg(tok.card_bg).fg(tok.fg_primary));
    let newline_pill = " Shift+Enter newline ";
    let inner_input_rect = input_block.inner(input_box_rect);
    let first_row_w = visual_rows
        .first()
        .map(|row| Span::raw(row.prefix).width() + Span::raw(&state.input[row.start..row.end]).width())
        .unwrap_or(2);
    let pill_w = Span::raw(newline_pill).width();
    let show_inline_pill = !compact
        && visual_rows.len() == 1
        && (inner_input_rect.width as usize) > first_row_w + pill_w + 4;
    if visual_rows.len() > visible {
        input_block = input_block.title_bottom(
            Line::from(format!(" {}/{} ", cur_row + 1, visual_rows.len()))
                .style(Style::default().fg(t.muted()))
                .right_aligned(),
        );
    } else if !show_inline_pill && !compact {
        input_block = input_block.title_bottom(
            Line::from(Span::styled(
                newline_pill,
                Style::default().fg(tok.fg_tertiary).bg(tok.card_bg),
            ))
            .right_aligned(),
        );
    }
    state.input_inner_rect = Some(inner_input_rect);

    let end_row = (scroll + visible).min(visual_rows.len());
    let input_lines: Vec<Line<'static>> = visual_rows[scroll..end_row]
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let mut spans = vec![
                Span::styled(
                    row.prefix,
                    Style::default().fg(t.accent()).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    state.input[row.start..row.end].to_string(),
                    Style::default().fg(t.fg()),
                ),
            ];
            if i == 0 && show_inline_pill {
                let used = spans.iter().map(Span::width).sum::<usize>();
                let pad = (inner_input_rect.width as usize).saturating_sub(used + pill_w);
                spans.push(Span::raw(" ".repeat(pad)));
                spans.push(Span::styled(
                    newline_pill,
                    Style::default()
                        .fg(tok.fg_secondary)
                        .bg(tok.keycap_bg),
                ));
            }
            Line::from(spans)
        })
        .collect();
    let input = Paragraph::new(input_lines).block(input_block);
    f.render_widget(input, input_box_rect);

    if state.show_keybindings || matches!(state.modal, OverlayModal::KeybindingsHelp) {
        let help = [
            "Keyboard Shortcuts (Esc to close)",
            "Tip: Press ^P to search and run any action without memorizing shortcuts.",
            "",
            "  ^P        Actions & command palette (primary navigation)",
            "  ^B        Toggle Context Rail / overlay drawer",
            "  Shift+Tab Cycle mode (supervised → read-only → autonomous)",
            "  ^T        Theme picker with live preview (6 presets)",
            "  ^J        Inspect background jobs",
            "  ^E        Expand / browse tool execution cards",
            "  ^L        Clear conversation",
            "  ^C        Abort active turn / clear input / quit",
            "  Esc ×2    Exit Champ (Esc once to abort active turn / close overlay)",
            "  !cmd      Run local shell command (!ls or ! ls)",
            "  /cmd      Slash commands (/model, /onboard, /doctor, /tasks)",
            "  @file     Attach file or workspace context",
            "",
            "Semantic Tool Bar Colors (▎):",
            "  Cyan      read / search (read_file, grep_search, repo_map)",
            "  Amber     write / edit (edit_file, write_file, apply_hunks)",
            "  Magenta   shell / exec (run_terminal_cmd, run_tests)",
            "  Purple    mcp / web / delegated agents",
        ]
        .join("\n");
        let popup = state.modal_transition.interpolate_rect(centered_rect(
            if compact { 92 } else { 72 },
            55,
            area,
        ));
        state.click_regions.modal_rect = Some(popup);
        f.render_widget(Clear, popup);
        f.render_widget(
            Paragraph::new(help)
                .scroll((state.modal_scroll.min(u16::MAX as usize) as u16, 0))
                .wrap(Wrap { trim: false })
                .style(Style::default().bg(t.llm_card_bg()).fg(t.fg()))
                .block(
                    Block::default()
                        .title(" Shortcuts ")
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(t.accent()))
                        .style(Style::default().bg(t.llm_card_bg()).fg(t.fg())),
                ),
            popup,
        );
    }

    if !state.toasts.is_empty() {
        let toast_width = area.width.min(48);
        let toast_area = Rect {
            x: area
                .x
                .saturating_add(area.width.saturating_sub(toast_width.saturating_add(1))),
            y: area.y,
            width: toast_width,
            height: area.height.min(4),
        };
        let tokens = super::theme::ThemeTokens::for_theme(state.theme);
        state.toasts.render(f, toast_area, &tokens);
    }
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let vert = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vert[1])[1]
}

/// Build structured, redacted, and output-bounded lines for the LSP Inspector view.
pub fn lsp_inspector_lines(state: &TuiState) -> Vec<Line<'static>> {
    let t = state.theme;
    let snap = &state.lsp_diagnostics;
    let (errors, warnings, infos, hints) = snap.counts();
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut used_bytes = 0usize;

    let (status_badge, status_detail, status_color) = match &snap.status {
        LspDiagnosticsStatus::Loading => (
            "LOADING",
            "Waiting for language server diagnostics…".to_string(),
            t.muted(),
        ),
        LspDiagnosticsStatus::Empty => (
            "EMPTY",
            "No diagnostics reported — workspace is clean.".to_string(),
            t.ok(),
        ),
        LspDiagnosticsStatus::Ready => (
            "READY",
            format!("{errors} error(s), {warnings} warning(s), {infos} info, {hints} hint(s)"),
            if errors > 0 {
                t.err()
            } else if warnings > 0 {
                t.warn()
            } else {
                t.ok()
            },
        ),
        LspDiagnosticsStatus::Stale => (
            "STALE",
            format!(
                "Cached diagnostics are stale ({errors} error(s), {warnings} warning(s)). Run lsp_diagnostics for the changed file; use wait_for_diagnostics if pending."
            ),
            t.warn(),
        ),
        LspDiagnosticsStatus::ServerError { message } => (
            "SERVER ERROR",
            sanitize_lsp_diagnostic_text(message, MAX_LSP_DIAGNOSTIC_MSG_CHARS),
            t.err(),
        ),
    };

    used_bytes += status_badge.len() + status_detail.len() + 16;
    lines.push(Line::from(vec![
        Span::styled(
            format!("Diagnostics [{status_badge}] "),
            Style::default()
                .fg(status_color)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(status_detail, Style::default().fg(t.fg())),
    ]));
    lines.push(Line::from(""));

    if snap.items.is_empty() {
        let empty_msg = match &snap.status {
            LspDiagnosticsStatus::Loading => "  Loading diagnostics from configured LSP servers…",
            LspDiagnosticsStatus::Empty => "  No diagnostics to display.",
            LspDiagnosticsStatus::Ready => "  No diagnostics to display.",
            LspDiagnosticsStatus::Stale => {
                "  Cached diagnostics are stale. Run lsp_diagnostics for the changed file; use wait_for_diagnostics if pending."
            }
            LspDiagnosticsStatus::ServerError { .. } => {
                "  Diagnostics unavailable while an LSP server is in an error state."
            }
        };
        lines.push(Line::from(Span::styled(
            empty_msg.to_string(),
            Style::default().fg(t.muted()),
        )));
    } else {
        let total = snap.total_count.max(snap.items.len());
        let mut rendered = 0usize;
        for entry in snap.items.iter().take(MAX_LSP_DIAGNOSTICS_RENDERED) {
            let sev_label = entry.severity.label();
            let sev_color = match entry.severity {
                LspDiagnosticSeverity::Error => t.err(),
                LspDiagnosticSeverity::Warning => t.warn(),
                LspDiagnosticSeverity::Info => t.accent(),
                LspDiagnosticSeverity::Hint => t.muted(),
            };
            let file = sanitize_lsp_diagnostic_text(&entry.file, MAX_LSP_DIAGNOSTIC_MSG_CHARS);
            let loc = format!("{file}:{}:{}", entry.line, entry.column);
            let msg = sanitize_lsp_diagnostic_text(&entry.message, MAX_LSP_DIAGNOSTIC_MSG_CHARS);
            let row_bytes = sev_label.len() + loc.len() + msg.len() + 10;
            if rendered > 0 && used_bytes.saturating_add(row_bytes) > MAX_LSP_INSPECTOR_BYTES {
                break;
            }
            used_bytes = used_bytes.saturating_add(row_bytes);
            rendered += 1;
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  [{sev_label}] "),
                    Style::default().fg(sev_color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(loc, Style::default().fg(t.accent())),
                Span::styled(format!(" — {msg}"), Style::default().fg(t.fg())),
            ]));
        }
        if total > rendered {
            lines.push(Line::from(Span::styled(
                format!(
                    "  … showing {rendered} of {total} diagnostics (output bounded; {} omitted)",
                    total.saturating_sub(rendered)
                ),
                Style::default().fg(t.muted()),
            )));
        }
    }

    lines.push(Line::from(""));
    let server_summary =
        sanitize_lsp_diagnostic_text(&state.lsp_summary, MAX_LSP_DIAGNOSTIC_MSG_CHARS);
    let server_header = format!("Servers ({server_summary}):");
    used_bytes = used_bytes.saturating_add(server_header.len() + 1);
    lines.push(Line::from(Span::styled(
        server_header,
        Style::default().fg(t.muted()).add_modifier(Modifier::BOLD),
    )));
    if state.lsp_details.is_empty() {
        lines.push(Line::from(Span::styled(
            "  (no LSP servers configured)".to_string(),
            Style::default().fg(t.muted()),
        )));
    } else {
        let mut omitted = 0usize;
        for (idx, detail) in state.lsp_details.iter().enumerate() {
            let safe = sanitize_lsp_diagnostic_text(detail, MAX_LSP_DIAGNOSTIC_MSG_CHARS);
            let line = format!("  • {safe}");
            let line_bytes = line.len() + 1;
            if used_bytes.saturating_add(line_bytes) > MAX_LSP_INSPECTOR_BYTES {
                omitted = state.lsp_details.len().saturating_sub(idx);
                break;
            }
            used_bytes = used_bytes.saturating_add(line_bytes);
            lines.push(Line::from(Span::styled(line, Style::default().fg(t.fg()))));
        }
        if omitted > 0 {
            lines.push(Line::from(Span::styled(
                format!("  … server details omitted (output bounded; {omitted} omitted)"),
                Style::default().fg(t.muted()),
            )));
        }
    }

    lines
}
