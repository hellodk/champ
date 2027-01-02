//! TUI state, theme tokens, worker message types, and transcript/autocomplete helpers.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Time window in which two consecutive `Esc` key presses in the main chat view stop Champ CLI.
pub const DOUBLE_ESC_EXIT_WINDOW: Duration = Duration::from_millis(1500);

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::Color;

use crate::agent::jobs::JobManager;
use crate::agent::llm::list_configured_models;
use crate::agent::tool_preview::ApprovalRequest;
use crate::agent::AgentRuntimeContext;
use crate::remote_ssh::SshTransportMetrics;
use crate::tui::tool_cards::{card_one_line, ToolRecord};

#[cfg(test)]
mod session_discovery_tests {
    use super::{TuiSessionDiscoveryState, TuiSessionDiscoveryWorker};
    use std::fs;

    #[test]
    fn session_discovery_keeps_initial_tui_list_empty_while_scan_is_pending() {
        let workspace = std::env::temp_dir().join(format!(
            "champ-tui-session-discovery-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&workspace);
        let sessions_dir = crate::session::sessions_dir(&workspace);
        fs::create_dir_all(&sessions_dir).unwrap();
        fs::write(
            sessions_dir.join("sess-initial.jsonl"),
            "{\"kind\":\"header\",\"id\":\"sess-initial\",\"createdAt\":1}\n",
        )
        .unwrap();

        let mut state = TuiSessionDiscoveryState::default();
        assert!(state.sessions().is_empty());
        assert!(!state.is_pending());
        let generation = state.begin_refresh().unwrap();
        let worker = TuiSessionDiscoveryWorker::new();
        worker.request(generation, workspace.clone()).unwrap();
        assert!(state.sessions().is_empty());
        assert!(state.is_pending());
        assert!(state.begin_refresh().is_none());

        let (result_generation, result) = worker.result_rx.recv().unwrap();
        assert!(state.complete(result_generation, result.unwrap()));
        assert_eq!(state.sessions().len(), 1);
        assert!(!state.is_pending());
        let _ = fs::remove_dir_all(workspace);
    }
}

#[cfg(test)]
mod delegated_agent_progress_tests {
    use super::{DelegatedAgentCard, DelegatedAgentEvent, DelegatedAgentStatus};
    use crate::agent::runtime_lifecycle::TerminalStatus;

    #[test]
    fn delegated_agent_progress_keeps_bounded_activity_and_terminal_state() {
        let mut card = DelegatedAgentCard::new("tool-1", "reviewer", "Review the patch");
        card.apply(DelegatedAgentEvent::Started);
        assert_eq!(card.status, DelegatedAgentStatus::Running);

        for n in 0..20 {
            card.apply(DelegatedAgentEvent::Activity(format!("step {n}")));
        }
        assert_eq!(card.activity.len(), 8);
        assert_eq!(card.activity.front().map(String::as_str), Some("step 12"));
        assert_eq!(card.activity.back().map(String::as_str), Some("step 19"));
        card.apply(DelegatedAgentEvent::Activity(
            "Running tool with key=sk-ant-abcdefghijk123456".into(),
        ));
        assert!(card.activity.back().unwrap().contains("[REDACTED]"));
        assert!(!card
            .activity
            .back()
            .unwrap()
            .contains("sk-ant-abcdefghijk123456"));

        card.apply(DelegatedAgentEvent::Finished(TerminalStatus::Completed));
        assert_eq!(card.status, DelegatedAgentStatus::Succeeded);
        card.apply(DelegatedAgentEvent::Finished(TerminalStatus::Cancelled));
        assert_eq!(card.status, DelegatedAgentStatus::Cancelled);
        card.apply(DelegatedAgentEvent::Finished(TerminalStatus::Failed));
        assert_eq!(card.status, DelegatedAgentStatus::Failed);
    }

    #[tokio::test]
    async fn worker_delegated_agent_event_invalidates_layout_and_clear_resets_state() {
        use super::{TuiState, TuiTheme, WorkerEvent};
        use crate::agent::providers::{detect_capabilities, ProviderKind};

        let workspace =
            std::env::temp_dir().join(format!("champ-delegate-state-{}", std::process::id()));
        let endpoint = crate::agent::llm::LlmEndpoint {
            id: "delegate-test".into(),
            name: "delegate-test".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:9".into(),
            model: "test".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "test", None),
        };
        let ctx = crate::agent::AgentRuntimeContext::new(&workspace, endpoint, false, false).await;
        let mut state = TuiState::new(&workspace, &ctx, TuiTheme::Dark);
        state.apply_worker_event(WorkerEvent::ToolStart {
            id: "tool-del-1".into(),
            name: "delegate_task".into(),
            summary: "reviewer: check diff".into(),
            path: None,
        });
        let rev_before = state.transcript_layout_revision;
        state.apply_worker_event(WorkerEvent::DelegatedAgent {
            parent_tool_id: "tool-del-1".into(),
            role: "reviewer".into(),
            task: "check diff".into(),
            event: DelegatedAgentEvent::Activity("Reading foo.rs".into()),
        });
        assert!(
            state.transcript_layout_revision > rev_before,
            "delegated-agent transcript update must invalidate layout cache"
        );
        state.expanded_delegated_agent = Some("tool-del-1".into());
        state.clear_conversation();
        assert!(state.delegated_agents.is_empty());
        assert!(state.delegated_agent_order.is_empty());
        assert!(state.expanded_delegated_agent.is_none());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuiTheme {
    Dark,
    Light,
    MidnightIndigo,
    Aurora,
    WarmPaper,
    AmberTerminal,
}

impl TuiTheme {
    pub const ALL: [TuiTheme; 6] = [
        Self::Light,
        Self::Dark,
        Self::MidnightIndigo,
        Self::Aurora,
        Self::WarmPaper,
        Self::AmberTerminal,
    ];

    pub fn parse_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "dark" => Some(Self::Dark),
            "light" => Some(Self::Light),
            "indigo" | "midnight" | "midnight-indigo" => Some(Self::MidnightIndigo),
            "aurora" => Some(Self::Aurora),
            "paper" | "warm-paper" => Some(Self::WarmPaper),
            "amber" | "amber-terminal" => Some(Self::AmberTerminal),
            _ => None,
        }
    }

    pub fn from_flag(s: Option<&str>) -> Self {
        s.and_then(Self::parse_name).unwrap_or(Self::Light)
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
            Self::MidnightIndigo => "Midnight Indigo",
            Self::Aurora => "Aurora",
            Self::WarmPaper => "Warm Paper",
            Self::AmberTerminal => "Amber Terminal",
        }
    }

    pub fn tagline(&self) -> &'static str {
        match self {
            Self::Light => "crisp daylight",
            Self::Dark => "cool slate night",
            Self::MidnightIndigo => "deep navy · indigo",
            Self::Aurora => "dark teal · cyan",
            Self::WarmPaper => "editorial cream",
            Self::AmberTerminal => "warm retro amber",
        }
    }

    pub fn cycle_all(self) -> Self {
        match self {
            Self::Light => Self::Dark,
            Self::Dark => Self::MidnightIndigo,
            Self::MidnightIndigo => Self::Aurora,
            Self::Aurora => Self::WarmPaper,
            Self::WarmPaper => Self::AmberTerminal,
            Self::AmberTerminal => Self::Light,
        }
    }

    pub fn toggle(&self) -> Self {
        match self {
            Self::Light => Self::Dark,
            _ => Self::Light,
        }
    }

    pub fn bg(&self) -> Color {
        match self {
            Self::Dark => Color::Rgb(11, 15, 25),
            Self::Light => Color::Rgb(249, 250, 251),
            Self::MidnightIndigo => Color::Rgb(13, 16, 32),
            Self::Aurora => Color::Rgb(10, 20, 24),
            Self::WarmPaper => Color::Rgb(250, 248, 245),
            Self::AmberTerminal => Color::Rgb(15, 15, 15),
        }
    }

    pub fn fg(&self) -> Color {
        match self {
            Self::Dark => Color::Rgb(249, 250, 251),
            Self::Light => Color::Rgb(17, 24, 39),
            Self::MidnightIndigo => Color::Rgb(241, 245, 249),
            Self::Aurora => Color::Rgb(240, 249, 255),
            Self::WarmPaper => Color::Rgb(28, 25, 23),
            Self::AmberTerminal => Color::Rgb(250, 247, 242),
        }
    }

    pub fn muted(&self) -> Color {
        match self {
            Self::Dark => Color::Rgb(203, 213, 225),
            Self::Light => Color::Rgb(75, 85, 99),
            Self::MidnightIndigo => Color::Rgb(203, 213, 225),
            Self::Aurora => Color::Rgb(203, 213, 225),
            Self::WarmPaper => Color::Rgb(68, 64, 60),
            Self::AmberTerminal => Color::Rgb(214, 211, 209),
        }
    }

    pub fn accent(&self) -> Color {
        match self {
            Self::Dark => Color::Rgb(96, 165, 250),
            Self::Light => Color::Rgb(29, 78, 216),
            Self::MidnightIndigo => Color::Rgb(165, 180, 252),
            Self::Aurora => Color::Rgb(56, 189, 248),
            Self::WarmPaper => Color::Rgb(29, 78, 216),
            Self::AmberTerminal => Color::Rgb(245, 158, 11),
        }
    }

    pub fn ok(&self) -> Color {
        match self {
            Self::Dark => Color::Rgb(74, 222, 128),
            Self::Light => Color::Rgb(22, 101, 52),
            Self::MidnightIndigo => Color::Rgb(52, 211, 153),
            Self::Aurora => Color::Rgb(74, 222, 128),
            Self::WarmPaper => Color::Rgb(21, 128, 61),
            Self::AmberTerminal => Color::Rgb(74, 222, 128),
        }
    }

    pub fn warn(&self) -> Color {
        match self {
            Self::Dark => Color::Rgb(251, 191, 36),
            Self::Light => Color::Rgb(180, 83, 9),
            Self::MidnightIndigo => Color::Rgb(251, 191, 36),
            Self::Aurora => Color::Rgb(250, 204, 21),
            Self::WarmPaper => Color::Rgb(180, 83, 9),
            Self::AmberTerminal => Color::Rgb(251, 191, 36),
        }
    }

    pub fn err(&self) -> Color {
        match self {
            Self::Dark => Color::Rgb(248, 113, 113),
            Self::Light => Color::Rgb(185, 28, 28),
            Self::MidnightIndigo => Color::Rgb(251, 113, 133),
            Self::Aurora => Color::Rgb(251, 113, 133),
            Self::WarmPaper => Color::Rgb(185, 28, 28),
            Self::AmberTerminal => Color::Rgb(248, 113, 113),
        }
    }

    pub fn user_card_bg(&self) -> Color {
        match self {
            Self::Dark => Color::Rgb(23, 37, 84),
            Self::Light => Color::Rgb(239, 246, 255),
            Self::MidnightIndigo => Color::Rgb(30, 41, 82),
            Self::Aurora => Color::Rgb(19, 50, 64),
            Self::WarmPaper => Color::Rgb(238, 242, 255),
            Self::AmberTerminal => Color::Rgb(43, 33, 18),
        }
    }

    pub fn llm_card_bg(&self) -> Color {
        match self {
            Self::Dark => Color::Rgb(17, 24, 39),
            Self::Light => Color::Rgb(255, 255, 255),
            Self::MidnightIndigo => Color::Rgb(21, 26, 48),
            Self::Aurora => Color::Rgb(17, 32, 38),
            Self::WarmPaper => Color::Rgb(255, 255, 255),
            Self::AmberTerminal => Color::Rgb(23, 23, 23),
        }
    }

    pub fn elevated_bg(&self) -> Color {
        match self {
            Self::Dark => Color::Rgb(23, 32, 51),
            Self::Light => Color::Rgb(243, 244, 246),
            Self::MidnightIndigo => Color::Rgb(30, 37, 66),
            Self::Aurora => Color::Rgb(23, 45, 54),
            Self::WarmPaper => Color::Rgb(243, 239, 234),
            Self::AmberTerminal => Color::Rgb(34, 34, 34),
        }
    }

    pub fn composer_bg(&self) -> Color {
        self.llm_card_bg()
    }

    pub fn hairline(&self) -> Color {
        match self {
            Self::Dark => Color::Rgb(55, 65, 81),
            Self::Light => Color::Rgb(209, 213, 219),
            Self::MidnightIndigo => Color::Rgb(45, 54, 92),
            Self::Aurora => Color::Rgb(35, 66, 78),
            Self::WarmPaper => Color::Rgb(214, 211, 209),
            Self::AmberTerminal => Color::Rgb(63, 58, 50),
        }
    }

    pub fn border(&self) -> Color {
        self.hairline()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscriptKind {
    User,
    Assistant,
    Tool,
    System,
    Error,
}

#[derive(Debug, Clone)]
pub struct InlineFailureAction {
    pub title: String,
    pub code_or_time: String,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct TranscriptItem {
    pub kind: TranscriptKind,
    pub meta_left: Option<String>,
    pub meta_right: Option<String>,
    pub text: String,
    pub inline_error: Option<InlineFailureAction>,
    pub tool_record_idx: Option<usize>,
}

impl TranscriptItem {
    pub fn simple(kind: TranscriptKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            meta_left: None,
            meta_right: None,
            text: text.into(),
            inline_error: None,
            tool_record_idx: None,
        }
    }
}

pub(crate) fn current_hh_mm() -> String {
    #[cfg(unix)]
    {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as libc::time_t)
            .unwrap_or(0);
        let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
        // SAFETY: `secs` and `tm` are valid pointers for `localtime_r`.
        let ptr = unsafe { libc::localtime_r(&secs, tm.as_mut_ptr()) };
        if !ptr.is_null() {
            // SAFETY: `localtime_r` initialized `tm` on non-null return.
            let local = unsafe { tm.assume_init() };
            return format!("{:02}:{:02}", local.tm_hour.clamp(0, 23), local.tm_min.clamp(0, 59));
        }
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mins_of_day = (secs / 60) % (24 * 60);
    format!("{:02}:{:02}", mins_of_day / 60, mins_of_day % 60)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActiveInspector {
    #[default]
    Chat,
    Jobs,
    Diffs,
    Plan,
    Mcp,
    Lsp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnboardModelRow {
    pub id: String,
    pub is_auto: bool,
    pub caps: Vec<String>,
    pub embed_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnboardingStep {
    EnterUrl,
    Probing {
        url: String,
    },
    EnterAuth {
        url: String,
        protocol: String,
        error: Option<String>,
    },
    SelectModel {
        url: String,
        protocol: String,
        endpoint_name: String,
        models: Vec<OnboardModelRow>,
        classified_models: Vec<serde_json::Value>,
        cursor: usize,
    },
    Saving,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnboardingModalState {
    pub url_input: String,
    pub url_cursor: usize,
    pub auth_input: String,
    pub auth_cursor: usize,
    pub auth_env_hint: String,
    pub saved_api_key: Option<String>,
    pub saved_api_key_env: Option<String>,
    pub error_banner: Option<String>,
    pub step: OnboardingStep,
}

impl OnboardingModalState {
    /// Route a key event through the reusable `SingleLineEditor` for the URL field.
    pub fn edit_url_key(&mut self, key: KeyEvent) -> bool {
        let mut ed = super::text_editor::SingleLineEditor::new(self.url_input.clone());
        ed.set_cursor(self.url_cursor);
        let handled = ed.handle_key(key);
        if handled {
            self.url_input = ed.text().to_string();
            self.url_cursor = ed.cursor();
            self.error_banner = None;
        }
        handled
    }

    /// Safely paste text into the URL field via `SingleLineEditor`.
    pub fn paste_url(&mut self, raw: &str) {
        let mut ed = super::text_editor::SingleLineEditor::new(self.url_input.clone());
        ed.set_cursor(self.url_cursor);
        ed.insert_paste(raw);
        self.url_input = ed.text().to_string();
        self.url_cursor = ed.cursor();
        self.error_banner = None;
    }

    /// Route a key event through the reusable masked `SingleLineEditor` for auth.
    pub fn edit_auth_key(&mut self, key: KeyEvent) -> bool {
        let mut ed = super::text_editor::SingleLineEditor::new_secret(self.auth_input.clone());
        ed.set_cursor(self.auth_cursor);
        let handled = ed.handle_key(key);
        if handled {
            self.auth_input = ed.text().to_string();
            self.auth_cursor = ed.cursor();
            self.error_banner = None;
        }
        handled
    }

    /// Safely paste text into the masked auth field via `SingleLineEditor`.
    pub fn paste_auth(&mut self, raw: &str) {
        let mut ed = super::text_editor::SingleLineEditor::new_secret(self.auth_input.clone());
        ed.set_cursor(self.auth_cursor);
        ed.insert_paste(raw);
        self.auth_input = ed.text().to_string();
        self.auth_cursor = ed.cursor();
        self.error_banner = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TranscriptScrollAnchor {
    pub item_index: usize,
    pub line_offset: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelegatedAgentStatus {
    Starting,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

pub use crate::agent::runtime_lifecycle::DelegatedAgentEvent;

#[derive(Debug, Clone)]
pub struct DelegatedAgentCard {
    pub parent_tool_id: String,
    pub role: String,
    pub task: String,
    pub status: DelegatedAgentStatus,
    pub activity: VecDeque<String>,
}

impl DelegatedAgentCard {
    const MAX_ACTIVITY: usize = 8;

    pub fn new(parent_tool_id: &str, role: &str, task: &str) -> Self {
        Self {
            parent_tool_id: parent_tool_id.to_string(),
            role: role.to_string(),
            task: crate::security::scrub_secrets_in_text(task),
            status: DelegatedAgentStatus::Starting,
            activity: VecDeque::new(),
        }
    }

    pub fn apply(&mut self, event: DelegatedAgentEvent) {
        match event {
            DelegatedAgentEvent::Started => self.status = DelegatedAgentStatus::Running,
            DelegatedAgentEvent::Activity(activity) => {
                let activity = crate::security::scrub_secrets_in_text(&activity);
                if !activity.is_empty() {
                    if self.activity.len() == Self::MAX_ACTIVITY {
                        self.activity.pop_front();
                    }
                    self.activity.push_back(activity);
                }
            }
            DelegatedAgentEvent::Finished(status) => {
                self.status = match status {
                    crate::agent::runtime_lifecycle::TerminalStatus::Completed => {
                        DelegatedAgentStatus::Succeeded
                    }
                    crate::agent::runtime_lifecycle::TerminalStatus::Cancelled => {
                        DelegatedAgentStatus::Cancelled
                    }
                    crate::agent::runtime_lifecycle::TerminalStatus::Failed
                    | crate::agent::runtime_lifecycle::TerminalStatus::Closed => {
                        DelegatedAgentStatus::Failed
                    }
                };
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputVisualRow {
    pub start: usize,
    pub end: usize,
    pub prefix: &'static str,
    pub ends_with_wrap: bool,
}

fn input_char_width(ch: char) -> usize {
    if ch.is_ascii() {
        if ch.is_ascii_control() {
            0
        } else {
            1
        }
    } else {
        let mut buf = [0u8; 4];
        let s: &str = ch.encode_utf8(&mut buf);
        ratatui::text::Span::raw(s).width()
    }
}

pub fn input_text_width(text: &str) -> usize {
    text.chars().map(input_char_width).sum()
}

pub fn wrap_input_rows(text: &str, width: usize) -> Vec<InputVisualRow> {
    let content_w = width.saturating_sub(2).max(1);
    let mut rows = Vec::new();
    let mut line_start = 0usize;
    for (line_idx, logical) in text.split('\n').enumerate() {
        let line_end = line_start + logical.len();
        let mut row_start = line_start;
        let mut row_width = 0usize;
        let mut first_row_of_line = true;
        for (rel_idx, ch) in logical.char_indices() {
            let abs_idx = line_start + rel_idx;
            let cw = input_char_width(ch);
            if row_width > 0 && row_width + cw > content_w {
                rows.push(InputVisualRow {
                    start: row_start,
                    end: abs_idx,
                    prefix: if line_idx == 0 && first_row_of_line {
                        "> "
                    } else {
                        "  "
                    },
                    ends_with_wrap: true,
                });
                first_row_of_line = false;
                row_start = abs_idx;
                row_width = cw;
            } else {
                row_width += cw;
            }
        }
        rows.push(InputVisualRow {
            start: row_start,
            end: line_end,
            prefix: if line_idx == 0 && first_row_of_line {
                "> "
            } else {
                "  "
            },
            ends_with_wrap: false,
        });
        line_start = line_end + 1;
    }
    if rows.is_empty() {
        rows.push(InputVisualRow {
            start: 0,
            end: 0,
            prefix: "> ",
            ends_with_wrap: false,
        });
    }
    rows
}

pub fn cursor_visual_pos(rows: &[InputVisualRow], text: &str, cursor_pos: usize) -> (usize, usize) {
    let pos = cursor_pos.min(text.len());
    for (idx, row) in rows.iter().enumerate() {
        let matches = if row.ends_with_wrap {
            pos >= row.start && pos < row.end
        } else {
            pos >= row.start && pos <= row.end
        };
        if matches {
            let col = 2 + input_text_width(&text[row.start..pos]);
            return (idx, col);
        }
    }
    let last_idx = rows.len().saturating_sub(1);
    let last = &rows[last_idx];
    (last_idx, 2 + input_text_width(&text[last.start..last.end]))
}

pub fn byte_index_at_visual_col(row: &InputVisualRow, text: &str, target_col: usize) -> usize {
    let content_col = target_col.saturating_sub(2);
    let mut col = 0usize;
    for (rel_idx, ch) in text[row.start..row.end].char_indices() {
        let cw = input_char_width(ch);
        if col + cw > content_col {
            return row.start + rel_idx;
        }
        col += cw;
    }
    row.end
}

#[derive(Debug, Clone, Default)]
pub struct TuiClickRegions {
    pub composer_model: Option<Rect>,
    pub composer_health: Option<Rect>,
    pub composer_mode: Option<Rect>,
    pub composer_sandbox: Option<Rect>,
    pub attention_drawer_btn: Option<Rect>,
    pub attention_doctor_btn: Option<Rect>,
    pub rail_rows: Vec<(Rect, ActiveInspector)>,
    pub inspector_back_btn: Option<Rect>,
    pub retry_last_btn: Option<Rect>,
    pub switch_endpoint_btn: Option<Rect>,
    pub diagnose_btn: Option<Rect>,
    pub modal_rect: Option<Rect>,
    pub jump_to_latest_btn: Option<Rect>,
    pub modal_list_rows: Vec<(Rect, usize)>,
    pub autocomplete_popup_rect: Option<Rect>,
    pub autocomplete_rows: Vec<(Rect, usize)>,
    pub tool_card_rows: Vec<(Rect, usize)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointRow {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub base_url: String,
    pub enabled: bool,
    pub credential_label: String,
    pub model_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndpointModelEditMode {
    None,
    Add {
        input: super::text_editor::SingleLineEditor,
    },
    Rename {
        old_id: String,
        input: super::text_editor::SingleLineEditor,
    },
    EditCaps {
        model_id: String,
        input: super::text_editor::SingleLineEditor,
    },
    EditContextWindow {
        model_id: String,
        input: super::text_editor::SingleLineEditor,
    },
    ConfirmRemove {
        model_id: String,
    },
}

pub fn filter_endpoint_models<'a>(
    models: &'a [crate::provider_cmd::EndpointModelEntry],
    filter: &str,
) -> Vec<&'a crate::provider_cmd::EndpointModelEntry> {
    let q = filter.trim().to_ascii_lowercase();
    if q.is_empty() {
        return models.iter().collect();
    }
    models
        .iter()
        .filter(|m| {
            m.id.to_ascii_lowercase().contains(&q)
                || m.caps.iter().any(|c| c.to_ascii_lowercase().contains(&q))
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndpointModalMode {
    List {
        cursor: usize,
    },
    Edit {
        id: String,
        field: usize,
        name: super::text_editor::SingleLineEditor,
        base_url: super::text_editor::SingleLineEditor,
        enabled: bool,
        credential: super::text_editor::SingleLineEditor,
        clear_credential: bool,
        error: Option<String>,
    },
    Models {
        endpoint_id: String,
        endpoint_name: String,
        cursor: usize,
        models: Vec<crate::provider_cmd::EndpointModelEntry>,
        filter: String,
        searching: bool,
        edit_mode: EndpointModelEditMode,
        notice: Option<String>,
        error: Option<String>,
    },
    ConfirmDelete {
        id: String,
        name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayModal {
    None,
    ModelPicker { cursor: usize, filter: String },
    Settings { cursor: usize },
    Integrations,
    Sessions { cursor: usize },
    ConfirmSessionDelete { cursor: usize, row: SessionRow },
    ConfirmPruneStaleSessions { cursor: usize, count: usize },
    Jobs { cursor: usize },
    Plan,
    Details,
    Doctor,
    Audit,
    Logs,
    Policy,
    RoutingExplain,
    Onboarding(Box<OnboardingModalState>),
    Endpoints(Box<EndpointModalMode>),
    ActionPalette { cursor: usize, filter: String },
    ThemePicker { cursor: usize, previous: TuiTheme },
    KeybindingsHelp,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum EndpointHealthStatus {
    #[default]
    Unknown,
    Empty,
    NoModel,
    Checking,
    Online {
        latency_ms: u64,
    },
    AuthError(String),
    Offline(String),
    InvalidConfig(String),
    Disabled,
}

impl EndpointHealthStatus {
    pub fn badge(&self) -> String {
        match self {
            EndpointHealthStatus::Unknown => "○ Unchecked".into(),
            EndpointHealthStatus::Empty => "○ No endpoint".into(),
            EndpointHealthStatus::NoModel => "○ No model".into(),
            EndpointHealthStatus::Checking => "◌ Checking…".into(),
            EndpointHealthStatus::Online { latency_ms } => format!("● Online ({latency_ms}ms)"),
            EndpointHealthStatus::AuthError(_) => "● Auth error".into(),
            EndpointHealthStatus::Offline(_) => "● Offline".into(),
            EndpointHealthStatus::InvalidConfig(_) => "● Invalid config".into(),
            EndpointHealthStatus::Disabled => "○ Disabled".into(),
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            EndpointHealthStatus::AuthError(msg)
            | EndpointHealthStatus::Offline(msg)
            | EndpointHealthStatus::InvalidConfig(msg) => Some(msg.as_str()),
            _ => None,
        }
    }

    /// Redacted, user-safe explanation of the current connection state.
    pub fn explanation(&self) -> String {
        match self {
            EndpointHealthStatus::Empty => {
                "No LLM endpoint is configured yet. Add an Ollama or OpenAI-compatible endpoint to get started.".into()
            }
            EndpointHealthStatus::NoModel => {
                "Endpoint is configured, but no models are registered in its catalogue.".into()
            }
            EndpointHealthStatus::Unknown => {
                "Endpoint connectivity has not been checked in this session.".into()
            }
            EndpointHealthStatus::Checking => {
                "Connecting to endpoint and checking available models…".into()
            }
            EndpointHealthStatus::Online { latency_ms } => {
                format!("Connected and responding ({latency_ms}ms latency).")
            }
            EndpointHealthStatus::AuthError(msg) => {
                format!(
                    "Authentication failed: {}",
                    crate::security::scrub_secrets_in_text(msg)
                )
            }
            EndpointHealthStatus::Offline(msg) => {
                format!(
                    "Endpoint is unreachable: {}",
                    crate::security::scrub_secrets_in_text(msg)
                )
            }
            EndpointHealthStatus::InvalidConfig(msg) => {
                format!(
                    "Endpoint configuration is invalid: {}",
                    crate::security::scrub_secrets_in_text(msg)
                )
            }
            EndpointHealthStatus::Disabled => {
                "Endpoint is currently disabled in configuration.".into()
            }
        }
    }

    /// Actionable next step for the current connection state.
    pub fn next_action(&self) -> &'static str {
        match self {
            EndpointHealthStatus::Empty => "Press n to add an endpoint.",
            EndpointHealthStatus::NoModel => "Press m to manage models and add one.",
            EndpointHealthStatus::Unknown => "Press p to test connectivity.",
            EndpointHealthStatus::Checking => "Wait for the probe to finish, or press Esc.",
            EndpointHealthStatus::Online { .. } => "Press Enter/e to edit or m to manage models.",
            EndpointHealthStatus::AuthError(_) => "Press e to update credentials, then p to retry.",
            EndpointHealthStatus::Offline(_) => {
                "Check that the server is running, then press p to retry."
            }
            EndpointHealthStatus::InvalidConfig(_) => {
                "Press e to fix the endpoint URL or settings."
            }
            EndpointHealthStatus::Disabled => "Press t to re-enable this endpoint.",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextSelection {
    pub start: (u16, u16),
    pub end: (u16, u16),
    pub dragging: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelChoiceInfo {
    pub display: String,
    pub provider: String,
    pub model: String,
    pub detail_id: String,
    pub endpoint_name: String,
    pub base_url: String,
    pub capabilities: Vec<String>,
}

impl ModelChoiceInfo {
    pub fn friendly_endpoint_name(&self) -> &str {
        if !self.endpoint_name.is_empty() {
            &self.endpoint_name
        } else if !self.detail_id.is_empty() {
            &self.detail_id
        } else {
            &self.provider
        }
    }
}

#[derive(Debug, Clone)]
pub enum ModelPickerRow {
    GroupHeader {
        endpoint_id: String,
        endpoint_name: String,
        base_url: String,
        provider: String,
    },
    Model {
        selectable_idx: usize,
        info: ModelChoiceInfo,
    },
    ActionsHeader,
    ManageModels {
        selectable_idx: usize,
    },
    AddEndpoint {
        selectable_idx: usize,
    },
    ManageEndpoints {
        selectable_idx: usize,
    },
}

pub fn format_model_display_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(after) = trimmed.split("models--").nth(1) {
        let repo_part = after.split('/').next().unwrap_or(after);
        if !repo_part.is_empty() {
            return repo_part.replace("--", "/");
        }
    }
    trimmed.trim_start_matches('/').to_string()
}

pub fn short_host_from_url(url: &str) -> String {
    let trimmed = url.trim();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let host_port = without_scheme.split('/').next().unwrap_or(without_scheme);
    host_port.to_string()
}

pub fn derive_friendly_endpoint_name(protocol: &str, url: &str) -> String {
    let host = short_host_from_url(url);
    let lower = protocol.to_ascii_lowercase();
    let proto_label = match lower.as_str() {
        "ollama" => "Ollama",
        "openai" => "OpenAI",
        "anthropic" => "Anthropic",
        "gemini" => "Gemini",
        "vllm" => "vLLM",
        "llamacpp" | "llama.cpp" => "llama.cpp",
        "openrouter" => "OpenRouter",
        "openai-compatible" | "openai_compatible" => "OpenAI-Compat",
        other if !other.is_empty() => other,
        _ => "Endpoint",
    };
    if host.is_empty() {
        proto_label.to_string()
    } else if host.starts_with("localhost") || host.starts_with("127.0.0.1") {
        format!("Local {proto_label} ({host})")
    } else {
        format!("{proto_label} ({host})")
    }
}

pub fn capability_tags(caps: &crate::agent::providers::ModelCapabilities) -> Vec<String> {
    let mut tags = Vec::new();
    if caps.supports_tools {
        tags.push("tools".into());
    }
    if caps.supports_vision {
        tags.push("vision".into());
    }
    if caps.supports_reasoning {
        tags.push("reason".into());
    }
    tags
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    pub id: String,
    pub label: String,
    pub created_at: Option<i64>,
    pub last_activity_at: i64,
    pub model: Option<String>,
    pub messages: usize,
    pub checkpoints: usize,
    pub preview: Option<String>,
    pub stale: bool,
    pub path: PathBuf,
}

#[derive(Debug, Default)]
struct TuiSessionDiscoveryState {
    generation: u64,
    pending: bool,
    sessions: Vec<SessionRow>,
    stale_count: usize,
    report: Option<String>,
}

impl TuiSessionDiscoveryState {
    #[cfg(test)]
    fn sessions(&self) -> &[SessionRow] {
        &self.sessions
    }

    #[cfg(test)]
    fn is_pending(&self) -> bool {
        self.pending
    }

    fn begin_refresh(&mut self) -> Option<u64> {
        if self.pending {
            return None;
        }
        self.generation = self.generation.wrapping_add(1);
        self.pending = true;
        self.report = None;
        Some(self.generation)
    }

    fn complete(
        &mut self,
        generation: u64,
        discovery: crate::session::BoundedSessionDiscovery,
    ) -> bool {
        if generation != self.generation || !self.pending {
            return false;
        }
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        self.stale_count = discovery
            .sessions
            .iter()
            .filter(|s| {
                crate::session::is_session_stale(s, now_ms, crate::session::STALE_SESSION_AGE_MS)
            })
            .count();
        self.sessions = discovery
            .sessions
            .into_iter()
            .map(|session| {
                let stale = crate::session::is_session_stale(
                    &session,
                    now_ms,
                    crate::session::STALE_SESSION_AGE_MS,
                );
                let title = session
                    .preview
                    .as_deref()
                    .map(|p| truncate_chars(p, 38))
                    .unwrap_or_else(|| truncate_chars(&session.id, 12));
                let age = crate::session::format_relative_age(session.last_activity_at, now_ms);
                let stale_tag = if stale { " [stale]" } else { "" };
                SessionRow {
                    label: format!("{title} · {} msgs · {age}{stale_tag}", session.messages),
                    id: session.id,
                    created_at: session.created_at,
                    last_activity_at: session.last_activity_at,
                    model: session.model,
                    messages: session.messages,
                    checkpoints: session.checkpoints,
                    preview: session.preview,
                    stale,
                    path: session.path,
                }
            })
            .collect();
        self.report = if discovery.omitted_entries > 0
            || discovery.oversized_entries > 0
            || discovery.invalid_entries > 0
        {
            Some(format!(
                "{} omitted by entry/byte budgets, {} oversized, {} invalid.",
                discovery.omitted_entries, discovery.oversized_entries, discovery.invalid_entries
            ))
        } else {
            None
        };
        self.pending = false;
        true
    }

    fn fail(&mut self, generation: u64, error: String) -> bool {
        if generation != self.generation || !self.pending {
            return false;
        }
        self.pending = false;
        self.report = Some(format!("scan failed: {error}"));
        true
    }
}

struct TuiSessionDiscoveryWorker {
    request_tx: mpsc::SyncSender<(u64, PathBuf)>,
    result_rx: mpsc::Receiver<(u64, Result<crate::session::BoundedSessionDiscovery, String>)>,
}

impl TuiSessionDiscoveryWorker {
    fn new() -> Self {
        let (request_tx, request_rx) = mpsc::sync_channel::<(u64, PathBuf)>(1);
        let (result_tx, result_rx) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok((generation, workspace)) = request_rx.recv() {
                let result = crate::session::discover_sessions_bounded(
                    &workspace,
                    crate::session::TUI_SESSION_DISCOVERY_BUDGET,
                );
                if result_tx.send((generation, result)).is_err() {
                    break;
                }
            }
        });
        Self {
            request_tx,
            result_rx,
        }
    }

    fn request(&self, generation: u64, workspace: PathBuf) -> Result<(), String> {
        self.request_tx
            .try_send((generation, workspace))
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => "session discovery worker is busy".to_string(),
                mpsc::TrySendError::Disconnected(_) => {
                    "session discovery worker stopped".to_string()
                }
            })
    }
}

#[derive(Debug)]
pub struct PendingApprovalState {
    pub request: ApprovalRequest,
    pub reply: mpsc::Sender<bool>,
}

#[derive(Debug)]
pub struct PendingQuestionState {
    pub question: String,
    pub options: Vec<String>,
    pub reply: mpsc::Sender<Option<String>>,
    pub answer: String,
    pub cursor: usize,
}

pub enum WorkerEvent {
    Delta(String),
    Reasoning(String),
    ToolStart {
        id: String,
        name: String,
        summary: String,
        path: Option<String>,
    },
    ToolOutput {
        id: String,
        chunk: String,
    },
    ToolResult {
        id: String,
        name: String,
        ok: bool,
        summary: String,
    },
    DelegatedAgent {
        parent_tool_id: String,
        role: String,
        task: String,
        event: DelegatedAgentEvent,
    },
    PlanUpdate(Vec<crate::agent::tools::TodoItem>),
    ApprovalRequest {
        request: ApprovalRequest,
        reply: mpsc::Sender<bool>,
    },
    AskUserRequest {
        question: String,
        options: Vec<String>,
        reply: mpsc::Sender<Option<String>>,
    },
    TurnFinished {
        ok: bool,
        cancelled: bool,
        message: String,
        provider: String,
        model: String,
        context_window: usize,
        tokens_est: usize,
        mode_label: String,
        route_label: String,
    },
    SlashFinished {
        provider: String,
        model: String,
        context_window: usize,
        tokens_est: usize,
        mode_label: String,
        route_label: String,
    },
    IntegrationsSync {
        mcp_summary: String,
        lsp_summary: String,
        mcp_details: Vec<String>,
        lsp_details: Vec<String>,
    },
    LspDiagnosticsSync {
        snapshot: crate::lsp_manager::LspDiagnosticsSnapshot,
    },
    SessionLoaded {
        session_id: String,
        items: Vec<TranscriptItem>,
    },
    Rewound {
        restored_files: Vec<String>,
        items: Vec<TranscriptItem>,
    },
    ConversationCleared,
    Info(String),
    OnboardProbeResult(Result<OnboardProbeSnapshot, String>),
    OnboardSaved(Result<OnboardSavedInfo, String>),
    EndpointHealthUpdate {
        endpoint_id: String,
        status: EndpointHealthStatus,
    },
    ActiveEndpointChanged {
        endpoint_id: String,
    },
    ModelSwitchAck {
        seq: u64,
    },
    DoctorReport {
        ok: bool,
        llm_ok: bool,
        latency_ms: Option<u64>,
        endpoint_id: String,
        report: String,
    },
}

#[derive(Debug, Clone)]
pub struct OnboardSavedInfo {
    pub summary: String,
    pub provider: String,
    pub model: String,
    pub context_window: usize,
    pub route_label: String,
}

#[derive(Debug, Clone)]
pub struct OnboardProbeSnapshot {
    pub url: String,
    pub protocol: String,
    pub models: Vec<OnboardModelRow>,
    pub classified_models: Vec<serde_json::Value>,
    pub auth_required: bool,
    pub error: Option<String>,
    pub latency_ms: u64,
}

pub enum WorkerCmd {
    Prompt(String),
    Slash(String),
    ResumeSession {
        id: String,
        path: PathBuf,
    },
    Shell(String),
    SyncIntegrations,
    RunSetup,
    SwitchModel {
        provider: String,
        model: String,
    },
    SetMode {
        read_only: bool,
        auto_approve: bool,
    },
    OnboardProbe {
        url: String,
        api_key: Option<String>,
        api_key_env: Option<String>,
    },
    OnboardSave {
        url: String,
        protocol: String,
        name: String,
        classified_models: Vec<serde_json::Value>,
        selected: Option<String>,
        api_key: Option<String>,
        api_key_env: Option<String>,
    },
    ProbeAllEndpoints,
    RunDoctor,
    Quit,
}

pub fn transcript_items_from_messages(messages: &[serde_json::Value]) -> Vec<TranscriptItem> {
    let mut items = Vec::new();
    for (idx, msg) in messages.iter().enumerate() {
        let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
        let content = msg.get("content").and_then(|v| v.as_str()).unwrap_or("");
        match role {
            "system" => {
                if idx > 0 && !content.trim().is_empty() {
                    items.push(TranscriptItem::simple(
                        TranscriptKind::System,
                        content.to_string(),
                    ));
                }
            }
            "user" => {
                items.push(TranscriptItem::simple(
                    TranscriptKind::User,
                    content.to_string(),
                ));
            }
            "assistant" => {
                if !content.is_empty() {
                    items.push(TranscriptItem::simple(
                        TranscriptKind::Assistant,
                        content.to_string(),
                    ));
                }
                if let Some(tcs) = msg.get("tool_calls").and_then(|v| v.as_array()) {
                    for tc in tcs {
                        let name = tc
                            .get("function")
                            .and_then(|f| f.get("name"))
                            .and_then(|n| n.as_str())
                            .or_else(|| tc.get("name").and_then(|n| n.as_str()))
                            .unwrap_or("tool");
                        items.push(TranscriptItem::simple(
                            TranscriptKind::Tool,
                            format!("↳ {name}"),
                        ));
                    }
                }
            }
            "tool" => {
                let compact = content.replace('\n', " ");
                items.push(TranscriptItem::simple(
                    TranscriptKind::Tool,
                    truncate_chars(&compact, 120),
                ));
            }
            _ => {}
        }
    }
    items
}

pub fn terminal_auto_diagnostics(workspace: &Path) -> bool {
    if let Ok(v) = std::env::var("CHAMP_AUTO_DIAGNOSTICS") {
        let trimmed = v.trim();
        if trimmed == "0"
            || trimmed.eq_ignore_ascii_case("false")
            || trimmed.eq_ignore_ascii_case("off")
        {
            return false;
        }
        if trimmed == "1"
            || trimmed.eq_ignore_ascii_case("true")
            || trimmed.eq_ignore_ascii_case("on")
        {
            return true;
        }
    }
    crate::lsp_manager::resolve_lsp_config(workspace).auto_diagnostics
}

pub fn index_status_label(workspace: &Path) -> String {
    if crate::index_cmd::is_index_watch_active(workspace) {
        return "index: live".into();
    }
    let cache = crate::index_cmd::index_cache_path(workspace);
    let has_vector = crate::index_cmd::read_index_manifest(&cache).is_some();
    let has_fts = crate::index_fts::fts_db_path(&cache).is_file();
    match (has_vector, has_fts) {
        (true, true) => "index: vector + FTS5".into(),
        (true, false) => "index: vector".into(),
        (false, true) => "index: FTS5 only".into(),
        (false, false) => "none (champ index)".into(),
    }
}

pub fn route_label_from_state() -> String {
    crate::routing_state::last_snapshot()
        .map(|s| format!("{} · {}/{}", s.task_type, s.provider, s.model))
        .unwrap_or_default()
}

pub fn job_rows(workspace: &Path) -> Vec<String> {
    JobManager::global()
        .list(Some(workspace))
        .into_iter()
        .map(|j| crate::agent::jobs::format_job_line(&j))
        .collect()
}

pub fn doctor_dot_label(_workspace: &Path) -> (String, String) {
    match crate::agent::llm::resolve_endpoint() {
        Ok(e) => (
            "ok".into(),
            format!("doctor: ok ({}/{})", e.kind.as_str(), e.model),
        ),
        Err(msg) => ("fail".into(), format!("doctor: fail ({msg})")),
    }
}

pub fn is_always_allow_approval_input(key: KeyEvent) -> bool {
    matches!(key.code, KeyCode::Char('a') | KeyCode::Char('A'))
}

pub fn scan_workspace_pick_files(workspace: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for entry in walkdir::WalkDir::new(workspace)
        .max_depth(4)
        .into_iter()
        .filter_entry(|e| {
            let name = e.file_name().to_str().unwrap_or("");
            e.depth() == 0 || !matches!(name, ".git" | "node_modules" | "target" | "dist")
        })
        .filter_map(|e| e.ok())
    {
        if entry.file_type().is_file() {
            if let Ok(rel) = entry.path().strip_prefix(workspace) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
                if out.len() >= 300 {
                    break;
                }
            }
        }
    }
    out.sort();
    out
}

pub fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    if i == 0 {
        return 0;
    }
    i -= 1;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

pub fn next_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    if i >= s.len() {
        return s.len();
    }
    i += 1;
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// Clamp `idx` down to a valid extended Unicode grapheme cluster boundary.
pub fn clamp_to_grapheme_boundary(s: &str, idx: usize) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    let pos = idx.min(s.len());
    let mut last = 0usize;
    for (g_idx, _) in s.grapheme_indices(true) {
        if g_idx == pos {
            return g_idx;
        }
        if g_idx > pos {
            return last;
        }
        last = g_idx;
    }
    if pos >= s.len() {
        s.len()
    } else {
        last
    }
}

/// Previous extended Unicode grapheme cluster boundary before `idx` (never splits ZWJ emoji or combining marks).
pub fn prev_grapheme_boundary(s: &str, idx: usize) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    let pos = idx.min(s.len());
    let mut prev = 0usize;
    for (g_idx, _) in s.grapheme_indices(true) {
        if g_idx >= pos {
            return prev;
        }
        prev = g_idx;
    }
    prev
}

/// Next extended Unicode grapheme cluster boundary after `idx` (never splits ZWJ emoji or combining marks).
pub fn next_grapheme_boundary(s: &str, idx: usize) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    let pos = idx.min(s.len());
    for (g_idx, g) in s.grapheme_indices(true) {
        if g_idx == pos {
            return g_idx + g.len();
        }
        if g_idx > pos {
            return g_idx;
        }
    }
    s.len()
}

fn is_word_grapheme(g: &str) -> bool {
    g.chars()
        .next()
        .is_some_and(|c| c.is_alphanumeric() || c == '_')
}

fn is_ws_grapheme(g: &str) -> bool {
    g.chars().all(char::is_whitespace)
}

/// Move one word backward from `idx` using grapheme-cluster boundaries (Ctrl+Left / Alt+B / Ctrl+W).
pub fn prev_word_boundary(s: &str, idx: usize) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    let pos = clamp_to_grapheme_boundary(s, idx);
    if pos == 0 {
        return 0;
    }
    let graphemes: Vec<(usize, &str)> = s[..pos].grapheme_indices(true).collect();
    let mut i = graphemes.len();
    while i > 0 && is_ws_grapheme(graphemes[i - 1].1) {
        i -= 1;
    }
    if i == 0 {
        return 0;
    }
    let target_is_word = is_word_grapheme(graphemes[i - 1].1);
    while i > 0 {
        let g = graphemes[i - 1].1;
        if is_ws_grapheme(g) || is_word_grapheme(g) != target_is_word {
            break;
        }
        i -= 1;
    }
    graphemes.get(i).map(|(b, _)| *b).unwrap_or(0)
}

/// Move one word forward from `idx` using grapheme-cluster boundaries (Ctrl+Right / Alt+F).
pub fn next_word_boundary(s: &str, idx: usize) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    let pos = clamp_to_grapheme_boundary(s, idx);
    if pos >= s.len() {
        return s.len();
    }
    let graphemes: Vec<(usize, &str)> = s[pos..].grapheme_indices(true).collect();
    let mut i = 0usize;
    while i < graphemes.len() && is_ws_grapheme(graphemes[i].1) {
        i += 1;
    }
    if i >= graphemes.len() {
        return s.len();
    }
    let target_is_word = is_word_grapheme(graphemes[i].1);
    while i < graphemes.len() {
        let g = graphemes[i].1;
        if is_ws_grapheme(g) || is_word_grapheme(g) != target_is_word {
            break;
        }
        i += 1;
    }
    graphemes
        .get(i)
        .map(|(rel, _)| pos + *rel)
        .unwrap_or(s.len())
}

pub const MAX_COMPOSER_UNDO: usize = 100;

pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    super::cell_text::truncate_display_width(s, max_chars)
}

pub fn tail_chars(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let skip = count.saturating_sub(max_chars.saturating_sub(1));
    let mut out = String::from("…");
    out.extend(s.chars().skip(skip));
    out
}

pub fn format_mcp_summary(statuses: &[crate::mcp_client::McpServerStatus]) -> String {
    if statuses.is_empty() {
        return "0 configured".into();
    }
    let connected = statuses.iter().filter(|s| s.connected).count();
    let errs = statuses.iter().filter(|s| s.error.is_some()).count();
    if errs > 0 {
        format!("{connected}/{} connected ({errs} err)", statuses.len())
    } else {
        format!("{connected}/{} connected", statuses.len())
    }
}

pub fn format_mcp_details(statuses: &[crate::mcp_client::McpServerStatus]) -> Vec<String> {
    statuses
        .iter()
        .map(|s| {
            let state = if s.connected {
                "connected"
            } else {
                "disconnected"
            };
            let err = s
                .error
                .as_deref()
                .map(|e| format!(" — err: {e}"))
                .unwrap_or_default();
            format!(
                "{} [{}] {state} ({} tools){err}",
                s.name, s.transport, s.tool_count
            )
        })
        .collect()
}

pub use crate::lsp_manager::{
    LspDiagnosticEntry, LspDiagnosticSeverity, LspDiagnosticsSnapshot, LspDiagnosticsStatus,
};

pub const MAX_LSP_DIAGNOSTICS_RENDERED: usize = 50;
pub const MAX_LSP_DIAGNOSTIC_MSG_CHARS: usize = 200;
pub const MAX_LSP_INSPECTOR_BYTES: usize = 8 * 1024;

/// Redact secrets/tokens and bound single-line diagnostic or server error text (#554).
pub fn sanitize_lsp_diagnostic_text(raw: &str, max_chars: usize) -> String {
    let single_line: String = raw
        .chars()
        .map(|c| match c {
            '\r' | '\n' | '\t' => ' ',
            other => other,
        })
        .collect();
    let scrubbed = crate::security::scrub_secrets_unbounded(single_line.trim());
    truncate_chars(&scrubbed, max_chars)
}

/// Compact inline diagnostic badge for the cockpit composer-top status strip.
/// Returns `None` when empty or loading so the cockpit stays compact at rest.
pub fn format_lsp_cockpit_badge(snapshot: &LspDiagnosticsSnapshot) -> Option<String> {
    match &snapshot.status {
        LspDiagnosticsStatus::Loading | LspDiagnosticsStatus::Empty => None,
        LspDiagnosticsStatus::Ready => {
            if snapshot.has_diagnostics() {
                Some(format!("LSP {}", snapshot.compact_counts_label()))
            } else {
                None
            }
        }
        LspDiagnosticsStatus::Stale => {
            if snapshot.has_diagnostics() {
                Some(format!("LSP stale {}", snapshot.compact_counts_label()))
            } else {
                Some("LSP stale".into())
            }
        }
        LspDiagnosticsStatus::ServerError { .. } => {
            if snapshot.has_diagnostics() {
                Some(format!("LSP err · {}", snapshot.compact_counts_label()))
            } else {
                Some("LSP err".into())
            }
        }
    }
}

/// Compact label for the Context Rail `Diags` row.
pub fn format_lsp_rail_diag_label(snapshot: &LspDiagnosticsSnapshot) -> String {
    match &snapshot.status {
        LspDiagnosticsStatus::Loading => "loading…".into(),
        LspDiagnosticsStatus::Empty => "0 issues".into(),
        LspDiagnosticsStatus::Ready => snapshot.compact_counts_label(),
        LspDiagnosticsStatus::Stale => {
            if snapshot.has_diagnostics() {
                format!("stale ({})", snapshot.compact_counts_label())
            } else {
                "stale".into()
            }
        }
        LspDiagnosticsStatus::ServerError { .. } => "server err".into(),
    }
}

pub fn format_lsp_summary(statuses: &[crate::lsp_manager::LspServerStatus]) -> String {
    if statuses.is_empty() {
        return "0 configured".into();
    }
    let running = statuses.iter().filter(|s| s.running).count();
    let errs = statuses.iter().filter(|s| s.error.is_some()).count();
    if errs > 0 {
        format!("{running}/{} running ({errs} err)", statuses.len())
    } else {
        format!("{running}/{} running", statuses.len())
    }
}

pub fn format_lsp_details(statuses: &[crate::lsp_manager::LspServerStatus]) -> Vec<String> {
    use crate::lsp_manager::LspServerState;
    statuses
        .iter()
        .map(|s| {
            let state = match s.state {
                LspServerState::Starting => "starting",
                LspServerState::Ready => "ready",
                LspServerState::Unhealthy => "unhealthy",
                LspServerState::Restarting => "restarting",
                LspServerState::Stopped => "stopped",
            };
            let diags = if s.diagnostics_files > 0 {
                format!(" [{} diag files]", s.diagnostics_files)
            } else {
                String::new()
            };
            let err = s
                .error
                .as_deref()
                .map(|e| {
                    format!(
                        " — err: {}",
                        sanitize_lsp_diagnostic_text(e, MAX_LSP_DIAGNOSTIC_MSG_CHARS)
                    )
                })
                .unwrap_or_default();
            format!("{} ({}) {state}{diags}{err}", s.id, s.command)
        })
        .collect()
}

pub type SharedPendingModelSwitch = std::sync::Arc<std::sync::Mutex<Option<(u64, String)>>>;

pub struct TuiState {
    pub workspace: PathBuf,
    pub workspace_label: String,
    pub model_label: String,
    pub provider_label: String,
    pub mode_label: String,
    pub effective_permission_profile: String,
    pub mode_locked_reason: Option<String>,
    pub route_label: String,
    pub index_label: String,
    pub doctor_dot: String,
    pub doctor_report: String,
    pub policy_path: String,
    pub context_window: usize,
    pub tokens_est: usize,
    pub mcp_summary: String,
    pub lsp_summary: String,
    pub mcp_details: Vec<String>,
    pub lsp_details: Vec<String>,
    pub lsp_diagnostics: LspDiagnosticsSnapshot,
    pub theme: TuiTheme,
    pub input: String,
    pub cursor_pos: usize,
    pub composer_undo_stack: VecDeque<(String, usize)>,
    pub composer_redo_stack: VecDeque<(String, usize)>,
    pub pending_external_editor: bool,
    pub composer_chord_ctrl_x: bool,
    pub prompt_history: Vec<String>,
    pub history_index: Option<usize>,
    pub history_draft: String,
    pub scroll_from_bottom: u16,
    pub scroll_anchor: Option<TranscriptScrollAnchor>,
    pub unseen_new_items: usize,
    pub last_chat_area: Option<Rect>,
    pub(crate) last_synced_scroll_from_bottom: u16,
    pub(crate) streaming_unseen_counted: bool,
    pub transcript: Vec<TranscriptItem>,
    pub(crate) transcript_layout_revision: u64,
    pub(crate) transcript_layout_cache: RefCell<
        Option<(
            u16,
            u64,
            TuiTheme,
            super::cockpit_render::TranscriptPrefixLayout,
        )>,
    >,
    pub streaming_buf: String,
    pub reasoning_buf: String,
    pub busy: bool,
    pub turn_started_at: Option<std::time::Instant>,
    pub checkpoint_count: usize,
    pub queued_prompts: VecDeque<String>,
    pub dispatch_next_queued: bool,
    pub pending_model_switch: Option<(u64, String)>,
    next_model_switch_seq: u64,
    pub live_model_switch: Option<SharedPendingModelSwitch>,
    pub tick: usize,
    pub modal: OverlayModal,
    pub show_technical_details: bool,
    pub pending_approval: Option<PendingApprovalState>,
    pub approval_scroll: usize,
    pub tool_records: Vec<ToolRecord>,
    pub tool_id_map: HashMap<String, usize>,
    pub tool_transcript_idx: HashMap<String, usize>,
    pub delegated_agents: HashMap<String, DelegatedAgentCard>,
    pub delegated_agent_order: Vec<String>,
    pub expanded_delegated_agent: Option<String>,
    pub pending_tool_paths: HashMap<String, String>,
    pub expanded_tool: Option<usize>,
    pub next_tool_card_id: u64,
    pub pending_question: Option<PendingQuestionState>,
    pub session_always_approve: bool,
    pub session_allowed_tools: HashSet<String>,
    pub session_allowed_shell_prefixes: Vec<String>,
    pub persistent_allowed_tools: HashSet<String>,
    pub should_quit: bool,
    pub last_esc_at: Option<Instant>,
    pub available_models: Vec<String>,
    pub model_infos: Vec<ModelChoiceInfo>,
    pub available_endpoints: Vec<EndpointRow>,
    pub available_sessions: Vec<SessionRow>,
    session_discovery_state: TuiSessionDiscoveryState,
    session_discovery_worker: TuiSessionDiscoveryWorker,
    pub available_skills: Vec<(String, String)>,
    pub available_files: Vec<String>,
    pub autocomplete_cursor: usize,
    pub plan_items: Vec<crate::agent::tools::TodoItem>,
    pub changed_files: Vec<String>,
    pub recorded_diffs: HashMap<String, String>,
    pub diff_inspector_selected: usize,
    pub diff_inspector_scroll: u16,
    pub diff_inspector_side_by_side: bool,
    pub active_error_card: Option<super::components::error_card::ErrorCardModel>,
    pub active_inspector: ActiveInspector,
    pub rail_pinned_override: Option<bool>,
    pub rail_overlay_open: bool,
    pub last_term_width: u16,
    pub input_inner_rect: Option<Rect>,
    pub input_scroll: usize,
    pub click_regions: TuiClickRegions,
    pub last_failed_prompt: Option<String>,
    pub health_latency_ms: Option<u64>,
    pub attention_reason: Option<String>,
    pub ssh_info: Option<SshTransportMetrics>,
    pub branch_label: String,
    pub git_branch: Option<String>,
    pub show_keybindings: bool,
    pub mouse_capture_enabled: bool,
    pub pending_terminal_clear: bool,
    pub pending_bell: Option<super::bell::BellCue>,
    pub logs_scroll: usize,
    pub modal_scroll: usize,
    pub worker_tx: Option<mpsc::Sender<WorkerCmd>>,
    pub active_endpoint_id: String,
    pub endpoint_health: HashMap<String, EndpointHealthStatus>,
    pub text_selection: Option<TextSelection>,
    pub last_frame_cells: super::cell_text::FrameCellSnapshot,
    pub copy_toast: Option<(String, usize)>,
    pub toasts: super::components::toast::ToastQueue,
    pub modal_transition: super::animations::TransitionState,
    pub stale_session_notice_shown: bool,
}

impl TuiState {
    pub fn new(workspace: &Path, ctx: &AgentRuntimeContext, theme: TuiTheme) -> Self {
        let configured = list_configured_models();
        let mut models: Vec<String> = configured
            .iter()
            .map(|m| format!("{}/{}", m.provider, m.model))
            .collect();
        let mut model_infos: Vec<ModelChoiceInfo> = configured
            .iter()
            .map(|m| ModelChoiceInfo {
                display: format!("{} · {}", m.provider, m.model),
                provider: m.provider.clone(),
                model: m.model.clone(),
                detail_id: m.endpoint_id.clone(),
                endpoint_name: m.endpoint_name.clone(),
                base_url: m.base_url.clone(),
                capabilities: capability_tags(&m.capabilities),
            })
            .collect();
        let current_full = format!("{}/{}", ctx.endpoint.kind.as_str(), ctx.endpoint.model);
        if !models.contains(&current_full) {
            models.insert(0, current_full);
            model_infos.insert(
                0,
                ModelChoiceInfo {
                    display: format!("{} · {}", ctx.endpoint.kind.as_str(), ctx.endpoint.model),
                    provider: ctx.endpoint.kind.as_str().to_string(),
                    model: ctx.endpoint.model.clone(),
                    detail_id: ctx.endpoint.id.clone(),
                    endpoint_name: derive_friendly_endpoint_name(
                        ctx.endpoint.kind.as_str(),
                        &ctx.endpoint.base_url,
                    ),
                    base_url: ctx.endpoint.base_url.clone(),
                    capabilities: capability_tags(&ctx.endpoint.capabilities),
                },
            );
        }
        let loaded_skills = crate::skills::load_cli_skills(workspace, false, None);
        let available_skills = loaded_skills
            .skills
            .into_iter()
            .map(|s| (s.name, s.description))
            .collect();
        let available_files = scan_workspace_pick_files(workspace);

        let mcp_statuses = ctx.mcp.statuses();
        let mcp_summary = format_mcp_summary(&mcp_statuses);
        let mcp_details = format_mcp_details(&mcp_statuses);

        let mode_label = if ctx.read_only {
            "read-only"
        } else if ctx.auto_approve {
            "autonomous"
        } else {
            "supervised"
        }
        .to_string();

        let tokens_est = ctx
            .token_calibration
            .estimate_messages_tokens(&ctx.messages);
        let doctor_dot = if !ctx.endpoint.base_url.is_empty() || !ctx.endpoint.model.is_empty() {
            "checking".to_string()
        } else {
            doctor_dot_label(workspace).0
        };
        let policy_path = workspace
            .join(".champ")
            .join("policy.json")
            .display()
            .to_string();
        let needs_onboarding =
            configured.is_empty() && crate::agent::llm::resolve_endpoint().is_err();
        let route_label = crate::routing_state::last_snapshot()
            .map(|s| format!("{} · {}", s.task_type, s.endpoint_id))
            .unwrap_or_else(|| ctx.endpoint.name.clone());
        let session_discovery_worker = TuiSessionDiscoveryWorker::new();

        let mut s = Self {
            workspace: workspace.to_path_buf(),
            workspace_label: workspace
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("workspace")
                .to_string(),
            model_label: ctx.endpoint.model.clone(),
            provider_label: ctx.endpoint.kind.as_str().to_string(),
            effective_permission_profile: mode_label.clone(),
            mode_label,
            mode_locked_reason: None,
            route_label,
            index_label: index_status_label(workspace),
            doctor_dot,
            doctor_report: String::new(),
            policy_path,
            context_window: ctx.endpoint.capabilities.context_window,
            tokens_est,
            mcp_summary,
            lsp_summary: "syncing…".into(),
            mcp_details,
            lsp_details: Vec::new(),
            lsp_diagnostics: LspDiagnosticsSnapshot::loading(),
            theme,
            input: String::new(),
            cursor_pos: 0,
            composer_undo_stack: VecDeque::new(),
            composer_redo_stack: VecDeque::new(),
            pending_external_editor: false,
            composer_chord_ctrl_x: false,
            prompt_history: Vec::new(),
            history_index: None,
            history_draft: String::new(),
            scroll_from_bottom: 0,
            scroll_anchor: None,
            unseen_new_items: 0,
            last_chat_area: None,
            last_synced_scroll_from_bottom: 0,
            streaming_unseen_counted: false,
            transcript: vec![TranscriptItem::simple(
                TranscriptKind::System,
                "Champ native Rust TUI ready. Type a task, or /help, /model, /settings, /mcp, /lsp, /plan, /details, /rewind, /quit.",
            )],
            transcript_layout_revision: 0,
            transcript_layout_cache: RefCell::new(None),
            streaming_buf: String::new(),
            reasoning_buf: String::new(),
            busy: false,
            turn_started_at: None,
            checkpoint_count: 0,
            queued_prompts: VecDeque::new(),
            dispatch_next_queued: false,
            pending_model_switch: None,
            next_model_switch_seq: 0,
            live_model_switch: None,
            tick: 0,
            modal: if needs_onboarding {
                OverlayModal::Onboarding(Self::fresh_onboarding_state())
            } else {
                OverlayModal::None
            },
            show_technical_details: false,
            pending_approval: None,
            approval_scroll: 0,
            tool_records: Vec::new(),
            tool_id_map: HashMap::new(),
            tool_transcript_idx: HashMap::new(),
            delegated_agents: HashMap::new(),
            delegated_agent_order: Vec::new(),
            expanded_delegated_agent: None,
            pending_tool_paths: HashMap::new(),
            expanded_tool: None,
            next_tool_card_id: 1,
            pending_question: None,
            session_always_approve: false,
            session_allowed_tools: HashSet::new(),
            session_allowed_shell_prefixes: Vec::new(),
            persistent_allowed_tools: HashSet::new(),
            should_quit: false,
            last_esc_at: None,
            available_models: models,
            model_infos,
            available_endpoints: Vec::new(),
            available_sessions: Vec::new(),
            session_discovery_state: TuiSessionDiscoveryState::default(),
            session_discovery_worker,
            available_skills,
            available_files,
            autocomplete_cursor: 0,
            plan_items: Vec::new(),
            changed_files: Vec::new(),
            recorded_diffs: HashMap::new(),
            diff_inspector_selected: 0,
            diff_inspector_scroll: 0,
            diff_inspector_side_by_side: false,
            active_error_card: None,
            active_inspector: ActiveInspector::Chat,
            rail_pinned_override: None,
            rail_overlay_open: false,
            last_term_width: 120,
            input_inner_rect: None,
            input_scroll: 0,
            click_regions: TuiClickRegions::default(),
            last_failed_prompt: None,
            health_latency_ms: None,
            attention_reason: None,
            ssh_info: None,
            branch_label: Self::detect_git_branch(workspace).unwrap_or_else(|| "no git".into()),
            git_branch: Self::detect_git_branch(workspace),
            show_keybindings: false,
            mouse_capture_enabled: super::clipboard::mouse_enabled_from_env(),
            pending_terminal_clear: false,
            pending_bell: None,
            logs_scroll: 0,
            modal_scroll: 0,
            worker_tx: None,
            active_endpoint_id: ctx.endpoint.id.clone(),
            endpoint_health: HashMap::new(),
            text_selection: None,
            last_frame_cells: super::cell_text::FrameCellSnapshot::default(),
            copy_toast: None,
            toasts: super::components::toast::ToastQueue::default(),
            modal_transition: super::animations::TransitionState::completed(),
            stale_session_notice_shown: false,
        };
        for tool in crate::allowlist::load_tools(workspace) {
            s.persistent_allowed_tools.insert(tool);
        }
        if ctx.messages.len() > 1 {
            s.transcript = transcript_items_from_messages(&ctx.messages);
            s.rebuild_prompt_history();
            if let Some(sid) = ctx.session_id.as_deref() {
                s.push_item(TranscriptKind::System, format!("Loaded session '{sid}'."));
            }
        }
        s.refresh_sessions();
        s
    }

    pub fn fresh_onboarding_state() -> Box<OnboardingModalState> {
        let default_url = "http://127.0.0.1:11434".to_string();
        let url_cursor = default_url.len();
        Box::new(OnboardingModalState {
            url_input: default_url,
            url_cursor,
            auth_input: String::new(),
            auth_cursor: 0,
            auth_env_hint: "env:OPENAI_API_KEY or paste key".into(),
            saved_api_key: None,
            saved_api_key_env: None,
            error_banner: None,
            step: OnboardingStep::EnterUrl,
        })
    }

    fn detect_git_branch(workspace: &Path) -> Option<String> {
        let out = std::process::Command::new("git")
            .args(["rev-parse", "--abbrev-ref", "HEAD"])
            .current_dir(workspace)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let branch = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if branch.is_empty() {
            None
        } else {
            Some(branch)
        }
    }

    pub fn active_job_count(&self) -> usize {
        JobManager::global()
            .list(Some(&self.workspace))
            .into_iter()
            .filter(|j| crate::agent::jobs::is_job_active(&j.status))
            .count()
    }

    pub fn refresh_background_job_attention(&mut self) {
        const PREFIX: &str = "Background jobs:";
        match crate::agent::jobs::background_job_attention_message(&self.workspace) {
            Some(msg) => {
                if self.attention_reason.is_none()
                    || self
                        .attention_reason
                        .as_deref()
                        .is_some_and(|r| r.starts_with(PREFIX))
                {
                    self.attention_reason = Some(format!("{PREFIX} {msg}"));
                }
            }
            None => {
                if self
                    .attention_reason
                    .as_deref()
                    .is_some_and(|r| r.starts_with(PREFIX))
                {
                    self.attention_reason = None;
                }
            }
        }
    }

    pub fn should_show_context_rail(&self, term_width: u16) -> bool {
        if term_width < 100 {
            return false;
        }
        self.rail_pinned_override.unwrap_or(true)
    }

    pub fn plan_done_count(&self) -> usize {
        self.plan_items
            .iter()
            .filter(|p| {
                p.status.eq_ignore_ascii_case("completed") || p.status.eq_ignore_ascii_case("done")
            })
            .count()
    }

    pub fn cycle_mode_labels(&self) -> String {
        match self.mode_label.as_str() {
            "supervised" => "read-only",
            "read-only" => "autonomous",
            _ => "supervised",
        }
        .to_string()
    }

    pub fn list_slash_commands(&self, query: &str) -> Vec<(String, String)> {
        let mut cmds: Vec<(String, String)> = vec![
            ("/help".into(), "Show commands & keybindings".into()),
            ("/model".into(), "Switch model mid-session".into()),
            ("/onboard".into(), "Onboard a new LLM endpoint".into()),
            (
                "/endpoints".into(),
                "Manage configured LLM endpoints (edit/delete)".into(),
            ),
            (
                "/doctor".into(),
                "Run connectivity & dependency diagnostics".into(),
            ),
            ("/mode".into(), "Set permission profile".into()),
            (
                "/theme".into(),
                "Open live theme picker (/theme [name])".into(),
            ),
            ("/settings".into(), "Open settings & theme".into()),
            ("/compact".into(), "Compact context window".into()),
            (
                "/sessions".into(),
                "Browse, list, or resume sessions (/sessions <id>)".into(),
            ),
            (
                "/rewind".into(),
                "Restore last file + message checkpoint".into(),
            ),
            ("/plan".into(), "Inspect current task plan".into()),
            (
                "/memory".into(),
                "Inspect or save cross-session memory entries".into(),
            ),
            (
                "/commit".into(),
                "Commit last turn's agent edits with dirty-tree isolation".into(),
            ),
            (
                "/diff".into(),
                "Show bounded working tree git diff (/diff [path])".into(),
            ),
            ("/details".into(), "Show workspace runtime context".into()),
            ("/skill".into(), "Activate a skill".into()),
            ("/skills".into(), "List available skills".into()),
            ("/mcp".into(), "Inspect MCP servers".into()),
            ("/lsp".into(), "Inspect LSP status".into()),
            ("/plugins".into(), "List loaded plugins".into()),
            ("/jobs".into(), "List background jobs".into()),
            ("/tasks".into(), "Inspect active background jobs".into()),
            ("/logs".into(), "View recent diagnostic log entries".into()),
            ("/audit".into(), "Inspect hash-chained audit log".into()),
            ("/policy".into(), "Inspect layered tool policy".into()),
            (
                "/routing".into(),
                "Explain last SmartRouter decision".into(),
            ),
            (
                "/copy".into(),
                "Copy last assistant response via OSC 52".into(),
            ),
            (
                "/copy code".into(),
                "Copy last fenced code block via OSC 52".into(),
            ),
            (
                "/mouse".into(),
                "Toggle mouse capture (/mouse on|off)".into(),
            ),
            (
                "/sandbox".into(),
                "Show or set shell sandbox (/sandbox on|off|auto)".into(),
            ),
            (
                "/queue".into(),
                "Inspect or clear queued prompts (/queue clear)".into(),
            ),
            ("/providers".into(), "Alias for /endpoints".into()),
            (
                "/integrations".into(),
                "Inspect configured integrations".into(),
            ),
            ("/ssh".into(), "Show or manage remote SSH workspace".into()),
            ("/kill-job".into(), "Stop a running background job".into()),
            (
                "/allow-session".into(),
                "Allow a tool for this session".into(),
            ),
            (
                "/export".into(),
                "Export session logs to a file (/export [json] [path])".into(),
            ),
            ("/clear".into(), "Clear conversation".into()),
            ("/quit".into(), "Exit Champ".into()),
        ];
        for (name, desc) in &self.available_skills {
            let cmd_name = format!("/{}", name.trim_start_matches('/'));
            if !cmds.iter().any(|(c, _)| c == &cmd_name) {
                cmds.push((cmd_name, format!("Skill: {desc}")));
            }
        }
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return cmds;
        }
        cmds.into_iter()
            .filter(|(c, d)| {
                c.to_ascii_lowercase().contains(&q) || d.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }

    pub fn list_at_suggestions(&self, query: &str) -> Vec<String> {
        let mut items = vec![
            "@Codebase".to_string(),
            "@Git".to_string(),
            "@Web".to_string(),
            "@Docs".to_string(),
        ];
        for f in &self.available_files {
            items.push(format!("@{f}"));
        }
        let q = query.trim_start_matches('@').to_ascii_lowercase();
        if q.is_empty() {
            return items.into_iter().take(10).collect();
        }
        items
            .into_iter()
            .filter(|s| s.to_ascii_lowercase().contains(&q))
            .take(10)
            .collect()
    }

    pub fn active_autocomplete(&self) -> Vec<String> {
        if self.input.starts_with('/') && !self.input.chars().any(char::is_whitespace) {
            return self
                .list_slash_commands(&self.input)
                .into_iter()
                .take(8)
                .map(|(c, d)| format!("{c}  — {d}"))
                .collect();
        }
        let prefix = &self.input[..self.cursor_pos.min(self.input.len())];
        if !prefix.is_empty() && !prefix.chars().last().is_some_and(char::is_whitespace) {
            let last_tok = prefix
                .rsplit_once(char::is_whitespace)
                .map(|(_, tok)| tok)
                .unwrap_or(prefix);
            if last_tok.starts_with('@') {
                return self.list_at_suggestions(last_tok);
            }
        }
        Vec::new()
    }

    pub fn clamp_autocomplete_cursor(&mut self) {
        let len = self.active_autocomplete().len();
        if len == 0 {
            self.autocomplete_cursor = 0;
        } else {
            self.autocomplete_cursor = self.autocomplete_cursor.min(len - 1);
        }
    }

    pub fn filtered_model_infos(&self, filter: &str) -> Vec<&ModelChoiceInfo> {
        let q = filter.trim().to_ascii_lowercase();
        if q.is_empty() {
            return self.model_infos.iter().collect();
        }
        self.model_infos
            .iter()
            .filter(|info| {
                info.detail_id.to_ascii_lowercase().contains(&q)
                    || info.endpoint_name.to_ascii_lowercase().contains(&q)
                    || info.base_url.to_ascii_lowercase().contains(&q)
                    || info.provider.to_ascii_lowercase().contains(&q)
                    || info.model.to_ascii_lowercase().contains(&q)
                    || info.display.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }

    pub fn grouped_model_picker_rows(&self, filter: &str) -> Vec<ModelPickerRow> {
        let filtered = self.filtered_model_infos(filter);
        let mut group_order: Vec<String> = Vec::new();
        let mut groups: HashMap<String, Vec<&ModelChoiceInfo>> = HashMap::new();
        for info in filtered {
            let key = if !info.detail_id.is_empty() {
                info.detail_id.clone()
            } else {
                format!("provider:{}", info.provider)
            };
            if !groups.contains_key(&key) {
                group_order.push(key.clone());
            }
            groups.entry(key).or_default().push(info);
        }

        let mut rows = Vec::new();
        let mut selectable_idx = 0usize;
        for key in group_order {
            if let Some(items) = groups.get(&key) {
                if let Some(first) = items.first() {
                    let friendly = if !first.endpoint_name.is_empty() {
                        first.endpoint_name.clone()
                    } else {
                        derive_friendly_endpoint_name(&first.provider, &first.base_url)
                    };
                    rows.push(ModelPickerRow::GroupHeader {
                        endpoint_id: first.detail_id.clone(),
                        endpoint_name: friendly,
                        base_url: first.base_url.clone(),
                        provider: first.provider.clone(),
                    });
                }
                for info in items {
                    rows.push(ModelPickerRow::Model {
                        selectable_idx,
                        info: (*info).clone(),
                    });
                    selectable_idx += 1;
                }
            }
        }
        rows.push(ModelPickerRow::ActionsHeader);
        rows.push(ModelPickerRow::ManageModels { selectable_idx });
        selectable_idx += 1;
        rows.push(ModelPickerRow::AddEndpoint { selectable_idx });
        selectable_idx += 1;
        rows.push(ModelPickerRow::ManageEndpoints { selectable_idx });
        rows
    }

    pub fn model_picker_selectable_count(&self, filter: &str) -> usize {
        self.filtered_model_infos(filter).len() + 3
    }

    pub fn trigger_endpoint_probes(&mut self, cmd_tx: Option<&mpsc::Sender<WorkerCmd>>) {
        self.refresh_endpoints();
        for ep in &self.available_endpoints {
            if !ep.enabled {
                self.endpoint_health
                    .insert(ep.id.clone(), EndpointHealthStatus::Disabled);
            } else if !matches!(
                self.endpoint_health.get(&ep.id),
                Some(EndpointHealthStatus::Checking)
            ) {
                self.endpoint_health
                    .insert(ep.id.clone(), EndpointHealthStatus::Checking);
            }
        }
        if let Some(tx) = cmd_tx.or(self.worker_tx.as_ref()) {
            let _ = tx.send(WorkerCmd::ProbeAllEndpoints);
        }
    }

    pub fn is_active_model(&self, info: &ModelChoiceInfo) -> bool {
        if !self.active_endpoint_id.is_empty() && !info.detail_id.is_empty() {
            info.model == self.model_label && info.detail_id == self.active_endpoint_id
        } else {
            info.model == self.model_label && info.provider == self.provider_label
        }
    }

    pub fn refresh_sessions(&mut self) {
        let Some(generation) = self.session_discovery_state.begin_refresh() else {
            return;
        };
        if let Err(error) = self
            .session_discovery_worker
            .request(generation, self.workspace.clone())
        {
            if self.session_discovery_state.fail(generation, error) {
                self.apply_session_discovery_report(self.session_discovery_state.report.clone());
            }
        }
    }

    pub fn poll_session_discovery(&mut self) {
        while let Ok((generation, result)) = self.session_discovery_worker.result_rx.try_recv() {
            let accepted = match result {
                Ok(discovery) => {
                    if !self.session_discovery_state.complete(generation, discovery) {
                        false
                    } else {
                        self.available_sessions = self.session_discovery_state.sessions.clone();
                        true
                    }
                }
                Err(error) => self.session_discovery_state.fail(generation, error),
            };
            if accepted {
                self.apply_session_discovery_report(self.session_discovery_state.report.clone());
            }
        }
    }

    fn apply_session_discovery_report(&mut self, report: Option<String>) {
        if let Some(report) = report {
            self.push_item(
                TranscriptKind::System,
                format!("Session discovery: {report}"),
            );
        }
        if !self.stale_session_notice_shown && self.session_discovery_state.stale_count > 0 {
            let stale_count = self.session_discovery_state.stale_count;
            self.stale_session_notice_shown = true;
            let msg = format!(
                "{stale_count} session(s) unused for over 7 days — open /sessions to review or clear them."
            );
            self.push_item(TranscriptKind::System, msg.clone());
            self.toasts
                .push(super::components::toast::ToastLevel::Warning, msg, 40);
        }
    }

    pub fn refresh_endpoints(&mut self) {
        let Ok(doc) = crate::config_cmd::read_providers_document() else {
            self.available_endpoints.clear();
            return;
        };
        let Some(arr) = doc.get("endpoints").and_then(|v| v.as_array()) else {
            self.available_endpoints.clear();
            return;
        };
        self.available_endpoints = arr
            .iter()
            .filter_map(|e| {
                let id = e.get("id").and_then(|v| v.as_str())?.to_string();
                let name = e
                    .get("name")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&id)
                    .to_string();
                let provider = e
                    .get("provider")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string();
                let base_url = e
                    .get("baseUrl")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let enabled = e.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
                let credential_label = match e.get("credential") {
                    Some(c) if c.is_object() => match c.get("kind").and_then(|v| v.as_str()) {
                        Some("env") => {
                            let name = c.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                            format!("env:{name}")
                        }
                        Some("keyring") => "keyring".to_string(),
                        Some(other) => other.to_string(),
                        None => "set".to_string(),
                    },
                    _ => "none".to_string(),
                };
                let model_count = e
                    .get("models")
                    .and_then(|v| v.as_array())
                    .map(|m| m.len())
                    .unwrap_or(0);
                Some(EndpointRow {
                    id,
                    name,
                    provider,
                    base_url,
                    enabled,
                    credential_label,
                    model_count,
                })
            })
            .collect();
    }

    pub fn refresh_models(&mut self) {
        let configured = list_configured_models();
        self.available_models = configured
            .iter()
            .map(|m| format!("{}/{}", m.provider, m.model))
            .collect();
        self.model_infos = configured
            .iter()
            .map(|m| ModelChoiceInfo {
                display: format!("{} · {}", m.provider, m.model),
                provider: m.provider.clone(),
                model: m.model.clone(),
                detail_id: m.endpoint_id.clone(),
                endpoint_name: m.endpoint_name.clone(),
                base_url: m.base_url.clone(),
                capabilities: capability_tags(&m.capabilities),
            })
            .collect();
    }

    pub fn rebuild_prompt_history(&mut self) {
        self.prompt_history.clear();
        self.history_index = None;
        self.history_draft.clear();
        for item in &self.transcript {
            if item.kind == TranscriptKind::User {
                let trimmed = item.text.trim();
                if !trimmed.is_empty()
                    && self.prompt_history.last().map(|p| p.as_str()) != Some(trimmed)
                {
                    self.prompt_history.push(trimmed.to_string());
                }
            }
        }
    }

    /// Export the current TUI transcript, expanded tool outputs, and inline errors
    /// to a secret-redacted file for troubleshooting.
    pub fn export_transcript_to_file(
        &self,
        as_json: bool,
        custom_path: Option<&str>,
    ) -> Result<PathBuf, String> {
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let ext = if as_json { "json" } else { "md" };
        let target = match custom_path.map(str::trim).filter(|s| !s.is_empty()) {
            Some(p) => {
                let pb = PathBuf::from(p);
                if pb.is_absolute() {
                    pb
                } else {
                    self.workspace.join(pb)
                }
            }
            None => self
                .workspace
                .join(".champ")
                .join("exports")
                .join(format!("session-{now_secs}.{ext}")),
        };
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }

        let content = if as_json {
            let items: Vec<serde_json::Value> = self
                .transcript
                .iter()
                .enumerate()
                .map(|(idx, item)| {
                    let kind = match item.kind {
                        TranscriptKind::User => "user",
                        TranscriptKind::Assistant => "assistant",
                        TranscriptKind::System => "system",
                        TranscriptKind::Error => "error",
                        TranscriptKind::Tool => "tool",
                    };
                    let mut obj = serde_json::json!({
                        "kind": kind,
                        "text": crate::security::scrub_secrets_unbounded(&item.text),
                    });
                    if let Some(err) = &item.inline_error {
                        obj["inline_error"] = serde_json::json!({
                            "title": err.title,
                            "code_or_time": err.code_or_time,
                            "detail": crate::security::scrub_secrets_unbounded(&err.detail),
                        });
                    }
                    if let Some(rec) = self
                        .tool_transcript_idx
                        .iter()
                        .find(|(_, &tidx)| tidx == idx)
                        .and_then(|(call_id, _)| self.tool_id_map.get(call_id))
                        .and_then(|&rec_idx| self.tool_records.get(rec_idx))
                    {
                        obj["tool"] = serde_json::json!({
                            "name": rec.name,
                            "expanded": rec.expanded_output(),
                        });
                    }
                    obj
                })
                .collect();
            let doc = serde_json::json!({
                "workspace": self.workspace.display().to_string(),
                "provider": self.provider_label,
                "model": self.model_label,
                "mode": self.mode_label,
                "route": self.route_label,
                "tokens_est": self.tokens_est,
                "mcp": self.mcp_summary,
                "lsp": self.lsp_summary,
                "items": items,
            });
            serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?
        } else {
            let mut out = String::new();
            out.push_str("# Champ Session Log Export\n\n");
            out.push_str(&format!(
                "- **Workspace:** `{}`\n- **Provider / Model:** `{}` / `{}`\n- **Mode / Route:** `{}` / `{}`\n- **Est. tokens:** {}\n- **MCP:** {}  ·  **LSP:** {}\n\n---\n\n",
                self.workspace.display(),
                self.provider_label,
                self.model_label,
                self.mode_label,
                self.route_label,
                self.tokens_est,
                self.mcp_summary,
                self.lsp_summary,
            ));
            for (idx, item) in self.transcript.iter().enumerate() {
                let heading = match item.kind {
                    TranscriptKind::User => "### User",
                    TranscriptKind::Assistant => "### Assistant",
                    TranscriptKind::System => "### System",
                    TranscriptKind::Error => "### Error",
                    TranscriptKind::Tool => "### Tool",
                };
                out.push_str(heading);
                out.push('\n');
                if let Some(rec) = self
                    .tool_transcript_idx
                    .iter()
                    .find(|(_, &tidx)| tidx == idx)
                    .and_then(|(call_id, _)| self.tool_id_map.get(call_id))
                    .and_then(|&rec_idx| self.tool_records.get(rec_idx))
                {
                    out.push_str("```text\n");
                    out.push_str(&rec.expanded_output());
                    out.push_str("\n```\n\n");
                    continue;
                }
                let text = crate::security::scrub_secrets_unbounded(&item.text);
                out.push_str(&text);
                out.push_str("\n\n");
                if let Some(err) = &item.inline_error {
                    out.push_str(&format!(
                        "> **{} ({})**\n> {}\n\n",
                        err.title,
                        err.code_or_time,
                        crate::security::scrub_secrets_unbounded(&err.detail)
                    ));
                }
            }
            out
        };

        std::fs::write(&target, content)
            .map_err(|e| format!("failed to write {}: {e}", target.display()))?;
        Ok(target)
    }

    pub fn clear_conversation(&mut self) {
        self.transcript.clear();
        self.history_index = None;
        self.history_draft.clear();
        self.invalidate_transcript_layout();
        self.streaming_buf.clear();
        self.reasoning_buf.clear();
        self.tool_records.clear();
        self.tool_id_map.clear();
        self.tool_transcript_idx.clear();
        self.delegated_agents.clear();
        self.delegated_agent_order.clear();
        self.expanded_delegated_agent = None;
        self.pending_tool_paths.clear();
        self.expanded_tool = None;
        self.plan_items.clear();
        self.changed_files.clear();
        self.recorded_diffs.clear();
        self.diff_inspector_selected = 0;
        self.diff_inspector_scroll = 0;
        self.active_error_card = None;
        self.approval_scroll = 0;
        self.tokens_est = 0;
        self.attention_reason = None;
        self.last_failed_prompt = None;
        self.text_selection = None;
        self.pending_terminal_clear = true;
        self.jump_to_bottom();
    }

    /// Save the current composer input + cursor onto the bounded undo stack before a mutation.
    pub fn push_composer_undo_snapshot(&mut self) {
        let snap = (self.input.clone(), self.cursor_pos);
        if self.composer_undo_stack.back() == Some(&snap) {
            return;
        }
        if self.composer_undo_stack.len() >= MAX_COMPOSER_UNDO {
            self.composer_undo_stack.pop_front();
        }
        self.composer_undo_stack.push_back(snap);
        self.composer_redo_stack.clear();
    }

    /// Undo the most recent composer edit (`Ctrl+Z`). Returns `true` if restored.
    pub fn composer_undo(&mut self) -> bool {
        let Some((prev_text, prev_cursor)) = self.composer_undo_stack.pop_back() else {
            return false;
        };
        if self.composer_redo_stack.len() >= MAX_COMPOSER_UNDO {
            self.composer_redo_stack.pop_front();
        }
        self.composer_redo_stack
            .push_back((self.input.clone(), self.cursor_pos));
        self.input = prev_text;
        self.cursor_pos = clamp_to_grapheme_boundary(&self.input, prev_cursor);
        self.history_index = None;
        self.history_draft.clear();
        self.clamp_autocomplete_cursor();
        true
    }

    /// Redo the most recently undone composer edit (`Ctrl+Y` / `Alt+Shift+Z`). Returns `true` if restored.
    pub fn composer_redo(&mut self) -> bool {
        let Some((next_text, next_cursor)) = self.composer_redo_stack.pop_back() else {
            return false;
        };
        if self.composer_undo_stack.len() >= MAX_COMPOSER_UNDO {
            self.composer_undo_stack.pop_front();
        }
        self.composer_undo_stack
            .push_back((self.input.clone(), self.cursor_pos));
        self.input = next_text;
        self.cursor_pos = clamp_to_grapheme_boundary(&self.input, next_cursor);
        self.history_index = None;
        self.history_draft.clear();
        self.clamp_autocomplete_cursor();
        true
    }

    /// Record a unified diff snapshot for a workspace file so `ActiveInspector::Diffs` renders it directly.
    pub fn record_file_diff(&mut self, path: impl Into<String>, diff_text: impl Into<String>) {
        let p = path.into();
        let d = diff_text.into();
        if p.is_empty() || d.trim().is_empty() {
            return;
        }
        if !self.changed_files.contains(&p) {
            self.changed_files.push(p.clone());
        }
        self.recorded_diffs.insert(p, d);
    }

    /// Files eligible for display in `ActiveInspector::Diffs` (recorded changed files or git dirty files).
    pub fn diff_inspector_files(&self) -> Vec<String> {
        if !self.changed_files.is_empty() {
            return self.changed_files.clone();
        }
        if !self.recorded_diffs.is_empty() {
            let mut keys: Vec<String> = self.recorded_diffs.keys().cloned().collect();
            keys.sort();
            return keys;
        }
        if let Ok(out) = std::process::Command::new("git")
            .args(["diff", "--name-only"])
            .current_dir(&self.workspace)
            .output()
        {
            if out.status.success() {
                let files: Vec<String> = String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                if !files.is_empty() {
                    return files;
                }
            }
        }
        Vec::new()
    }

    /// Resolve unified diff text for `rel_path` from recorded diffs, git diff, or a synthesized new-file diff.
    pub fn resolve_diff_for_file(&self, rel_path: &str) -> Option<String> {
        if let Some(recorded) = self.recorded_diffs.get(rel_path) {
            if !recorded.trim().is_empty() {
                return Some(recorded.clone());
            }
        }
        // Check `.champ/reviews.json` pending/recent edits for this file.
        if let Ok(text) = std::fs::read_to_string(self.workspace.join(".champ").join("reviews.json"))
        {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) {
                if let Some(entries) = val.get("entries").and_then(|v| v.as_array()) {
                    for entry in entries.iter().rev() {
                        if let Some(edits) = entry.get("edits").and_then(|v| v.as_array()) {
                            for edit in edits.iter().rev() {
                                if edit.get("path").and_then(|p| p.as_str()) == Some(rel_path) {
                                    let old = edit
                                        .get("oldContent")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("");
                                    let new = edit
                                        .get("newContent")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("");
                                    let (diff, _) =
                                        crate::agent::tool_preview::format_unified_diff(old, new);
                                    if !diff.trim().is_empty() {
                                        return Some(format!(
                                            "--- a/{rel_path}\n+++ b/{rel_path}\n{diff}"
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        // Fall back to `git diff -- <rel_path>`.
        if let Ok(out) = std::process::Command::new("git")
            .args(["diff", "--", rel_path])
            .current_dir(&self.workspace)
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).into_owned();
                if !s.trim().is_empty() {
                    return Some(s);
                }
            }
        }
        // Synthesize an added-file unified diff for newly created untracked files on disk.
        let full = self.workspace.join(rel_path);
        if full.is_file() {
            if let Ok(content) = std::fs::read_to_string(&full) {
                let mut lines = vec![
                    "--- /dev/null".to_string(),
                    format!("+++ b/{rel_path}"),
                    format!("@@ -0,0 +1,{} @@", content.lines().count().max(1)),
                ];
                for l in content.lines().take(400) {
                    lines.push(format!("+{l}"));
                }
                return Some(lines.join("\n"));
            }
        }
        None
    }

    pub fn apply_selected_autocomplete(&mut self) -> bool {
        if self.input.starts_with('/') && !self.input.chars().any(char::is_whitespace) {
            let matches = self.list_slash_commands(&self.input);
            let Some((cmd, _)) = matches.get(
                self.autocomplete_cursor
                    .min(matches.len().saturating_sub(1)),
            ) else {
                return false;
            };
            self.input = format!("{cmd} ");
            self.cursor_pos = self.input.len();
            self.autocomplete_cursor = 0;
            return true;
        }
        let prefix_slice = &self.input[..self.cursor_pos.min(self.input.len())];
        if let Some(at_pos) = prefix_slice.rfind('@') {
            let valid_boundary = at_pos == 0
                || prefix_slice[..at_pos]
                    .chars()
                    .last()
                    .is_some_and(char::is_whitespace);
            if valid_boundary {
                let token = &prefix_slice[at_pos..];
                if !token.contains(char::is_whitespace) {
                    let matches = self.list_at_suggestions(token);
                    let Some(chosen) = matches.get(
                        self.autocomplete_cursor
                            .min(matches.len().saturating_sub(1)),
                    ) else {
                        return false;
                    };
                    let replacement = format!("{chosen} ");
                    self.input
                        .replace_range(at_pos..self.cursor_pos, &replacement);
                    self.cursor_pos = at_pos + replacement.len();
                    self.autocomplete_cursor = 0;
                    return true;
                }
            }
        }
        false
    }

    pub fn is_following_bottom(&self) -> bool {
        self.scroll_from_bottom == 0
    }

    pub fn jump_to_bottom(&mut self) {
        self.scroll_from_bottom = 0;
        self.scroll_anchor = None;
        self.unseen_new_items = 0;
        self.streaming_unseen_counted = false;
        self.last_synced_scroll_from_bottom = 0;
    }

    pub fn page_scroll_step(&self) -> u16 {
        self.last_chat_area
            .map(|a| a.height.saturating_sub(2).max(6))
            .unwrap_or(6)
    }

    pub fn jump_to_top(&mut self) {
        self.scroll_up(u16::MAX);
    }

    pub fn scroll_up(&mut self, rows: u16) {
        if rows == 0 {
            return;
        }
        self.reconcile_external_scroll_mutation();
        if let Some(area) = self.last_chat_area {
            let layout = super::cockpit_render::compute_transcript_layout(self, area.width);
            let max_scroll = layout
                .total_visual_lines
                .saturating_sub(area.height as usize)
                .min(u16::MAX as usize) as u16;
            if max_scroll == 0 {
                self.jump_to_bottom();
                return;
            }
            let next = self.scroll_from_bottom.saturating_add(rows).min(max_scroll);
            self.scroll_from_bottom = next;
            self.last_synced_scroll_from_bottom = next;
            let scroll_top = max_scroll.saturating_sub(next) as usize;
            self.scroll_anchor = Some(super::cockpit_render::anchor_from_scroll_top(
                &layout, scroll_top,
            ));
        } else {
            let next = self.scroll_from_bottom.saturating_add(rows);
            self.scroll_from_bottom = next;
            self.last_synced_scroll_from_bottom = next;
            self.capture_scroll_anchor_unrendered();
        }
    }

    pub fn scroll_down(&mut self, rows: u16) {
        if rows == 0 {
            return;
        }
        self.reconcile_external_scroll_mutation();
        let next = self.scroll_from_bottom.saturating_sub(rows);
        if next == 0 {
            self.jump_to_bottom();
            return;
        }
        self.scroll_from_bottom = next;
        self.last_synced_scroll_from_bottom = next;
        if let Some(area) = self.last_chat_area {
            let layout = super::cockpit_render::compute_transcript_layout(self, area.width);
            let max_scroll = layout
                .total_visual_lines
                .saturating_sub(area.height as usize)
                .min(u16::MAX as usize) as u16;
            if max_scroll == 0 {
                self.jump_to_bottom();
                return;
            }
            let clamped = next.min(max_scroll);
            self.scroll_from_bottom = clamped;
            self.last_synced_scroll_from_bottom = clamped;
            let scroll_top = max_scroll.saturating_sub(clamped) as usize;
            self.scroll_anchor = Some(super::cockpit_render::anchor_from_scroll_top(
                &layout, scroll_top,
            ));
        } else {
            self.capture_scroll_anchor_unrendered();
        }
    }

    fn reconcile_external_scroll_mutation(&mut self) {
        if self.scroll_from_bottom == 0 {
            self.scroll_anchor = None;
            self.unseen_new_items = 0;
            self.streaming_unseen_counted = false;
            self.last_synced_scroll_from_bottom = 0;
        } else if self.scroll_from_bottom != self.last_synced_scroll_from_bottom {
            self.scroll_anchor = None;
        }
    }

    fn capture_scroll_anchor_unrendered(&mut self) {
        let width = self.last_term_width.max(40);
        let layout = super::cockpit_render::compute_transcript_layout(self, width);
        let scroll_top = layout
            .total_visual_lines
            .saturating_sub(self.scroll_from_bottom as usize);
        self.scroll_anchor = Some(super::cockpit_render::anchor_from_scroll_top(
            &layout, scroll_top,
        ));
    }

    fn prepare_for_transcript_append(&mut self) -> bool {
        self.reconcile_external_scroll_mutation();
        if self.scroll_from_bottom == 0 {
            return true;
        }
        if self.scroll_anchor.is_none() {
            if let Some(area) = self.last_chat_area {
                let layout = super::cockpit_render::compute_transcript_layout(self, area.width);
                let max_scroll = layout
                    .total_visual_lines
                    .saturating_sub(area.height as usize)
                    .min(u16::MAX as usize) as u16;
                if max_scroll == 0 {
                    self.jump_to_bottom();
                    return true;
                }
                let clamped = self.scroll_from_bottom.min(max_scroll);
                self.scroll_from_bottom = clamped;
                self.last_synced_scroll_from_bottom = clamped;
                let scroll_top = max_scroll.saturating_sub(clamped) as usize;
                self.scroll_anchor = Some(super::cockpit_render::anchor_from_scroll_top(
                    &layout, scroll_top,
                ));
            } else {
                self.last_synced_scroll_from_bottom = self.scroll_from_bottom;
                self.capture_scroll_anchor_unrendered();
            }
        }
        false
    }

    fn sync_scroll_from_bottom_from_anchor(&mut self) {
        let Some(anchor) = self.scroll_anchor else {
            return;
        };
        if let Some(area) = self.last_chat_area {
            let layout = super::cockpit_render::compute_transcript_layout(self, area.width);
            let max_scroll = layout
                .total_visual_lines
                .saturating_sub(area.height as usize)
                .min(u16::MAX as usize) as u16;
            let scroll_top =
                super::cockpit_render::scroll_top_from_anchor(&layout, anchor, max_scroll as usize)
                    as u16;
            let new_sfb = max_scroll.saturating_sub(scroll_top);
            if new_sfb == 0 {
                self.jump_to_bottom();
            } else {
                self.scroll_from_bottom = new_sfb;
                self.last_synced_scroll_from_bottom = new_sfb;
            }
        } else {
            let width = self.last_term_width.max(40);
            let layout = super::cockpit_render::compute_transcript_layout(self, width);
            let scroll_top = super::cockpit_render::scroll_top_from_anchor(
                &layout,
                anchor,
                layout.total_visual_lines,
            );
            let new_sfb = layout
                .total_visual_lines
                .saturating_sub(scroll_top)
                .clamp(1, u16::MAX as usize) as u16;
            self.scroll_from_bottom = new_sfb;
            self.last_synced_scroll_from_bottom = new_sfb;
        }
    }

    fn push_item_with_unseen_increment(
        &mut self,
        kind: TranscriptKind,
        text: impl Into<String>,
        increment_unseen: bool,
    ) {
        let was_following = self.prepare_for_transcript_append();
        self.transcript
            .push(TranscriptItem::simple(kind, text.into()));
        self.invalidate_transcript_layout();
        if was_following {
            self.jump_to_bottom();
        } else {
            if increment_unseen {
                self.unseen_new_items = self.unseen_new_items.saturating_add(1);
            }
            self.sync_scroll_from_bottom_from_anchor();
        }
    }

    pub fn push_item(&mut self, kind: TranscriptKind, text: impl Into<String>) {
        self.push_item_with_unseen_increment(kind, text, true);
    }

    pub fn push_user_prompt(&mut self, text: String, inline_error: Option<InlineFailureAction>) {
        let meta_left = if text.trim_start().starts_with('!') {
            "local shell".to_string()
        } else {
            String::new()
        };
        self.transcript.push(TranscriptItem {
            kind: TranscriptKind::User,
            meta_left: if meta_left.is_empty() {
                None
            } else {
                Some(meta_left)
            },
            meta_right: Some(current_hh_mm()),
            text,
            inline_error,
            tool_record_idx: None,
        });
        self.turn_started_at = Some(std::time::Instant::now());
        self.invalidate_transcript_layout();
        self.jump_to_bottom();
    }

    pub(crate) fn invalidate_transcript_layout(&mut self) {
        self.transcript_layout_revision = self.transcript_layout_revision.wrapping_add(1);
        *self.transcript_layout_cache.borrow_mut() = None;
    }

    pub fn request_model_switch(
        &mut self,
        target: &str,
        display_label: Option<&str>,
        cmd_tx: &mpsc::Sender<WorkerCmd>,
    ) {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.busy {
            self.next_model_switch_seq = self.next_model_switch_seq.wrapping_add(1).max(1);
            let seq = self.next_model_switch_seq;
            self.pending_model_switch = Some((seq, trimmed.to_string()));
            if let Some(slot) = &self.live_model_switch {
                let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
                *guard = Some((seq, trimmed.to_string()));
            }
            let shown = display_label
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format_model_display_name(trimmed));
            self.push_item(
                TranscriptKind::System,
                format!("Queued model switch to {shown} — will apply on the next step/turn."),
            );
            return;
        }
        self.pending_model_switch = None;
        if let Some(slot) = &self.live_model_switch {
            let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
            *guard = None;
        }
        let _ = cmd_tx.send(WorkerCmd::Slash(format!("/model {trimmed}")));
    }

    pub fn dispatch_queued_if_ready(
        &mut self,
        cmd_tx: &mpsc::Sender<WorkerCmd>,
        abort_flag: &std::sync::atomic::AtomicBool,
    ) -> bool {
        if self.busy {
            return false;
        }
        let mut dispatched_any = false;
        if let Some((seq, target)) = self.pending_model_switch.take() {
            if let Some(slot) = &self.live_model_switch {
                let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
                if guard.as_ref().is_some_and(|(s, _)| *s == seq) {
                    *guard = None;
                }
            }
            let _ = cmd_tx.send(WorkerCmd::Slash(format!("/model {target}")));
            dispatched_any = true;
        }
        if !self.dispatch_next_queued {
            return dispatched_any;
        }
        self.dispatch_next_queued = false;
        let Some(next) = self.queued_prompts.pop_front() else {
            return dispatched_any;
        };
        let remaining = self.queued_prompts.len();
        let note = if remaining > 0 {
            format!("Running queued prompt ({remaining} remaining in queue).")
        } else {
            "Running queued prompt.".to_string()
        };
        self.push_item(TranscriptKind::System, note);
        self.push_user_prompt(next.clone(), None);
        self.busy = true;
        self.invalidate_transcript_layout();
        self.streaming_buf.clear();
        abort_flag.store(false, std::sync::atomic::Ordering::SeqCst);
        let _ = cmd_tx.send(WorkerCmd::Prompt(next));
        true
    }

    pub fn apply_worker_event(&mut self, ev: WorkerEvent) {
        match ev {
            WorkerEvent::Delta(chunk) => {
                let was_following = self.prepare_for_transcript_append();
                self.streaming_buf.push_str(&chunk);
                if was_following {
                    self.jump_to_bottom();
                } else {
                    if !self.streaming_unseen_counted {
                        self.unseen_new_items = self.unseen_new_items.saturating_add(1);
                        self.streaming_unseen_counted = true;
                    }
                    self.sync_scroll_from_bottom_from_anchor();
                }
            }
            WorkerEvent::Reasoning(chunk) => {
                self.reasoning_buf.push_str(&chunk);
            }
            WorkerEvent::ToolStart {
                id,
                name,
                summary,
                path,
            } => {
                if !self.streaming_buf.is_empty() {
                    let buf = std::mem::take(&mut self.streaming_buf);
                    let already_counted = std::mem::take(&mut self.streaming_unseen_counted);
                    self.push_item_with_unseen_increment(
                        TranscriptKind::Assistant,
                        buf,
                        !already_counted,
                    );
                }
                if matches!(
                    name.as_str(),
                    "write_file" | "create_file" | "edit_file" | "apply_hunks" | "delete_file"
                ) {
                    if let Some(p) = path {
                        self.pending_tool_paths.insert(id.clone(), p);
                    }
                }
                let card_id = self.next_tool_card_id;
                self.next_tool_card_id += 1;
                let rec = ToolRecord::start(card_id, &name, &summary);
                let idx = self.tool_records.len();
                self.tool_records.push(rec);
                self.tool_id_map.insert(id.clone(), idx);
                let line = card_one_line(&self.tool_records[idx].to_card());
                let t_idx = self.transcript.len();
                self.tool_transcript_idx.insert(id, t_idx);
                self.push_item(TranscriptKind::Tool, line);
                if let Some(item) = self.transcript.get_mut(t_idx) {
                    item.tool_record_idx = Some(idx);
                }
            }
            WorkerEvent::ToolOutput { id, chunk } => {
                if let Some(&idx) = self.tool_id_map.get(&id) {
                    if let Some(rec) = self.tool_records.get_mut(idx) {
                        rec.append_live_output(&chunk);
                        self.invalidate_transcript_layout();
                    }
                }
            }
            WorkerEvent::ToolResult {
                id,
                name,
                ok,
                summary,
            } => {
                if let Some(p) = self.pending_tool_paths.remove(&id) {
                    if ok && !self.changed_files.contains(&p) {
                        self.changed_files.push(p);
                    }
                }
                let is_file_mutation = matches!(
                    name.as_str(),
                    "edit_file" | "write_file" | "apply_hunks" | "create_file" | "delete_file"
                );
                let checkpoint_tag = if ok && is_file_mutation {
                    self.checkpoint_count = self.checkpoint_count.saturating_add(1);
                    Some(format!("checkpoint #{}", self.checkpoint_count))
                } else {
                    None
                };
                if let Some(&idx) = self.tool_id_map.get(&id) {
                    if let Some(rec) = self.tool_records.get_mut(idx) {
                        rec.finish(ok, &summary);
                        let line = card_one_line(&rec.to_card());
                        let kind = if ok {
                            TranscriptKind::Tool
                        } else {
                            TranscriptKind::Error
                        };
                        if let Some(&t_idx) = self.tool_transcript_idx.get(&id) {
                            let was_following = self.prepare_for_transcript_append();
                            if let Some(item) = self.transcript.get_mut(t_idx) {
                                item.kind = kind;
                                item.text = line;
                                item.tool_record_idx = Some(idx);
                                if let Some(cp) = checkpoint_tag {
                                    item.meta_right = Some(cp);
                                }
                                self.invalidate_transcript_layout();
                                if was_following {
                                    self.jump_to_bottom();
                                } else {
                                    self.sync_scroll_from_bottom_from_anchor();
                                }
                            } else {
                                self.push_item(kind, line);
                            }
                        } else {
                            self.push_item(kind, line);
                        }
                    }
                } else {
                    let mark = if ok { "✓" } else { "✗" };
                    let snippet: String = summary.lines().take(3).collect::<Vec<_>>().join(" | ");
                    self.push_item(
                        if ok {
                            TranscriptKind::Tool
                        } else {
                            TranscriptKind::Error
                        },
                        format!("{mark}: {snippet}"),
                    );
                }
                if matches!(name.as_str(), "wait_for_diagnostics" | "lsp_diagnostics")
                    && summary.to_ascii_lowercase().contains("error")
                {
                    self.push_item(
                        TranscriptKind::System,
                        "⚠ LSP diagnostics reported errors — expand the tool card (Ctrl-E) for details.",
                    );
                }
                if ok
                    && matches!(
                        name.as_str(),
                        "edit_file" | "write_file" | "apply_hunks" | "create_file" | "delete_file"
                    )
                    && matches!(self.lsp_diagnostics.status, LspDiagnosticsStatus::Ready)
                    && self.lsp_diagnostics.has_diagnostics()
                {
                    self.lsp_diagnostics.status = LspDiagnosticsStatus::Stale;
                }
                if ok
                    && matches!(
                        name.as_str(),
                        "edit_file" | "write_file" | "apply_hunks" | "create_file"
                    )
                    && terminal_auto_diagnostics(&self.workspace)
                {
                    self.push_item(
                        TranscriptKind::System,
                        "Post-edit: autoDiagnostics is on — consider wait_for_diagnostics on changed files.",
                    );
                }
            }
            WorkerEvent::DelegatedAgent {
                parent_tool_id,
                role,
                task,
                event,
            } => {
                let is_new = !self.delegated_agents.contains_key(&parent_tool_id);
                let card = self
                    .delegated_agents
                    .entry(parent_tool_id.clone())
                    .or_insert_with(|| DelegatedAgentCard::new(&parent_tool_id, &role, &task));
                if is_new {
                    self.delegated_agent_order.push(parent_tool_id.clone());
                }
                card.apply(event);
                let status = match card.status {
                    DelegatedAgentStatus::Starting => "starting",
                    DelegatedAgentStatus::Running => "running",
                    DelegatedAgentStatus::Succeeded => "succeeded",
                    DelegatedAgentStatus::Failed => "failed",
                    DelegatedAgentStatus::Cancelled => "cancelled",
                };
                let activity = card.activity.back().map(String::as_str);
                let mut text = format!("DELEGATE · {} · {}", card.role, status);
                if let Some(activity) = activity {
                    text.push_str(" · ");
                    text.push_str(activity);
                }
                if let Some(&idx) = self.tool_transcript_idx.get(&parent_tool_id) {
                    if let Some(item) = self.transcript.get_mut(idx) {
                        item.text = crate::security::scrub_secrets_in_text(&text);
                        self.invalidate_transcript_layout();
                    }
                }
            }
            WorkerEvent::PlanUpdate(items) => {
                self.plan_items = items;
            }
            WorkerEvent::ApprovalRequest { request, reply } => {
                if let Some(ref pv) = request.preview {
                    if pv.preview_type == "diff" && pv.trusted && !pv.content.trim().is_empty() {
                        if let Some(ref paths) = pv.target_paths {
                            for p in paths {
                                self.recorded_diffs.insert(p.clone(), pv.content.clone());
                            }
                        }
                    }
                }
                let tool_name = request.tool_name.clone();
                let shell_prefix_allowed = request.tool_name == "run_terminal_cmd"
                    && request.allow_session_cache
                    && !super::approval_ui::is_high_risk_approval(&request)
                    && super::approval_ui::extract_approval_shell_command(&request).is_some_and(
                        |cmd| {
                            self.session_allowed_shell_prefixes
                                .iter()
                                .any(|pat| crate::policy_cmd::shell_pattern_matches(pat, &cmd))
                        },
                    );
                if shell_prefix_allowed
                    || (request.allow_session_cache
                        && (self.session_always_approve
                            || self.session_allowed_tools.contains(&tool_name)
                            || self.persistent_allowed_tools.contains(&tool_name)))
                {
                    let _ = reply.send(true);
                } else {
                    self.approval_scroll = 0;
                    self.pending_approval = Some(PendingApprovalState { request, reply });
                    self.pending_bell = Some(super::bell::BellCue::MutedWoodError);
                }
            }
            WorkerEvent::AskUserRequest {
                question,
                options,
                reply,
            } => {
                self.pending_question = Some(PendingQuestionState {
                    question,
                    options,
                    reply,
                    answer: String::new(),
                    cursor: 0,
                });
                self.pending_bell = Some(super::bell::BellCue::MutedWoodError);
            }
            WorkerEvent::TurnFinished {
                ok,
                cancelled,
                message,
                provider,
                model,
                context_window,
                tokens_est,
                mode_label,
                route_label,
            } => {
                let had_streamed = !self.streaming_buf.is_empty();
                if had_streamed {
                    let buf = std::mem::take(&mut self.streaming_buf);
                    let already_counted = std::mem::take(&mut self.streaming_unseen_counted);
                    self.push_item_with_unseen_increment(
                        TranscriptKind::Assistant,
                        buf,
                        !already_counted,
                    );
                } else {
                    self.streaming_unseen_counted = false;
                }
                if !message.is_empty() {
                    if cancelled {
                        self.push_item(TranscriptKind::System, message);
                    } else if !ok {
                        crate::diag_log::log_error(
                            "tui_turn",
                            &format!(
                                "provider={} model={} error={}",
                                self.provider_label, self.model_label, message
                            ),
                        );
                        self.attention_reason = Some(message.clone());
                        self.active_error_card = Some(
                            super::components::error_card::ErrorCardModel::from_message(
                                &self.provider_label,
                                &message,
                            ),
                        );
                        self.pending_bell = Some(super::bell::BellCue::MutedWoodError);
                        let attached_inline = if !had_streamed {
                            if let Some(last) = self.transcript.last_mut() {
                                if last.kind == TranscriptKind::User {
                                    self.last_failed_prompt = Some(last.text.clone());
                                    let code_hint =
                                        if message.to_ascii_lowercase().contains("refused")
                                            || message.to_ascii_lowercase().contains("connect")
                                        {
                                            "ECONNREFUSED"
                                        } else {
                                            "ERROR"
                                        };
                                    last.inline_error = Some(InlineFailureAction {
                                        title: format!("Request Failed · {}", self.provider_label),
                                        code_or_time: code_hint.to_string(),
                                        detail: message.clone(),
                                    });
                                    true
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        if !attached_inline {
                            self.push_item(TranscriptKind::Error, message);
                        }
                    } else if !had_streamed {
                        self.push_item(TranscriptKind::Assistant, message);
                    }
                }
                let turn_elapsed = self.turn_started_at.take().map(|t0| t0.elapsed());
                if ok && !cancelled {
                    if let Some(last_asst) = self
                        .transcript
                        .iter_mut()
                        .rev()
                        .find(|it| it.kind == TranscriptKind::Assistant)
                    {
                        if last_asst.meta_right.is_none() {
                            let mut parts = Vec::new();
                            if let Some(d) = turn_elapsed {
                                parts.push(super::tool_cards::format_compact_duration(d));
                            }
                            if tokens_est > 0 {
                                let tok_label = if tokens_est >= 1_000 {
                                    format!("{:.1}k tok", tokens_est as f64 / 1_000.0)
                                } else {
                                    format!("{tokens_est} tok")
                                };
                                parts.push(tok_label);
                            }
                            if !parts.is_empty() {
                                last_asst.meta_right = Some(parts.join(" · "));
                                self.invalidate_transcript_layout();
                            }
                        }
                    }
                }
                self.reasoning_buf.clear();
                self.pending_approval = None;
                self.approval_scroll = 0;
                self.pending_question = None;
                self.pending_tool_paths.clear();
                self.busy = false;
                self.dispatch_next_queued = !cancelled && !self.queued_prompts.is_empty();
                self.pending_approval = None;
                self.pending_question = None;
                self.provider_label = provider;
                self.model_label = model;
                self.context_window = context_window;
                self.tokens_est = tokens_est;
                self.mode_label = mode_label;
                if !route_label.is_empty() {
                    self.route_label = route_label;
                }
                if !cancelled {
                    self.pending_bell = Some(super::bell::BellCue::MutedWoodError);
                }
                let is_truncation = self.attention_reason.as_deref().is_some_and(|r| {
                    r.contains("finish_reason: length") || r.contains("finish_reason: max_tokens")
                });
                if !ok && !cancelled && !is_truncation {
                    self.doctor_dot = "down".into();
                    self.health_latency_ms = None;
                    if !self.active_endpoint_id.is_empty() {
                        let reason = self
                            .attention_reason
                            .clone()
                            .unwrap_or_else(|| "request failed".into());
                        self.endpoint_health.insert(
                            self.active_endpoint_id.clone(),
                            EndpointHealthStatus::Offline(reason),
                        );
                    }
                } else if ok {
                    self.doctor_dot = "ok".into();
                    self.attention_reason = None;
                    self.active_error_card = None;
                    self.last_failed_prompt = None;
                }
                self.index_label = index_status_label(&self.workspace);
            }
            WorkerEvent::SlashFinished {
                provider,
                model,
                context_window,
                tokens_est,
                mode_label,
                route_label,
            } => {
                self.provider_label = provider;
                self.model_label = model;
                self.context_window = context_window;
                self.tokens_est = tokens_est;
                self.mode_label = mode_label;
                if !route_label.is_empty() {
                    self.route_label = route_label;
                }
                // Sync doctor_dot from verified live endpoint health — never blindly assume "ok"
                match self.endpoint_health.get(&self.active_endpoint_id) {
                    Some(EndpointHealthStatus::Online { latency_ms }) => {
                        self.doctor_dot = "ok".into();
                        self.health_latency_ms = Some(*latency_ms);
                    }
                    Some(
                        EndpointHealthStatus::AuthError(_)
                        | EndpointHealthStatus::Offline(_)
                        | EndpointHealthStatus::InvalidConfig(_)
                        | EndpointHealthStatus::Empty
                        | EndpointHealthStatus::NoModel
                        | EndpointHealthStatus::Disabled,
                    ) => {
                        self.doctor_dot = "down".into();
                        self.health_latency_ms = None;
                    }
                    _ => {
                        self.doctor_dot = "checking".into();
                        self.health_latency_ms = None;
                    }
                }
                self.index_label = index_status_label(&self.workspace);
                self.refresh_sessions();
            }
            WorkerEvent::IntegrationsSync {
                mcp_summary,
                lsp_summary,
                mcp_details,
                lsp_details,
            } => {
                if lsp_summary.contains("err") && self.attention_reason.is_none() {
                    self.attention_reason = Some(format!("LSP {lsp_summary}"));
                } else if !lsp_summary.contains("err")
                    && self
                        .attention_reason
                        .as_deref()
                        .is_some_and(|r| r.starts_with("LSP "))
                {
                    self.attention_reason = None;
                }
                self.mcp_summary = mcp_summary;
                self.lsp_summary = lsp_summary;
                self.mcp_details = mcp_details;
                self.lsp_details = lsp_details;
            }
            WorkerEvent::LspDiagnosticsSync { snapshot } => {
                match &snapshot.status {
                    LspDiagnosticsStatus::ServerError { message } => {
                        if self.attention_reason.is_none() {
                            self.attention_reason = Some(format!(
                                "LSP error: {}",
                                sanitize_lsp_diagnostic_text(message, 64)
                            ));
                        }
                    }
                    LspDiagnosticsStatus::Empty | LspDiagnosticsStatus::Ready => {
                        if self
                            .attention_reason
                            .as_deref()
                            .is_some_and(|r| r.starts_with("LSP "))
                        {
                            self.attention_reason = None;
                        }
                    }
                    LspDiagnosticsStatus::Loading | LspDiagnosticsStatus::Stale => {}
                }
                self.lsp_diagnostics = snapshot;
            }
            WorkerEvent::SessionLoaded { session_id, items } => {
                self.clear_conversation();
                self.transcript.extend(items);
                self.rebuild_prompt_history();
                self.push_item(
                    TranscriptKind::System,
                    format!("Loaded session '{session_id}'."),
                );
                self.refresh_sessions();
            }
            WorkerEvent::Rewound {
                restored_files,
                items,
            } => {
                self.clear_conversation();
                self.transcript.extend(items);
                self.rebuild_prompt_history();
                let msg = if restored_files.is_empty() {
                    "Rewound conversation turn cleanly.".to_string()
                } else {
                    format!("Rewound turn and restored: {}", restored_files.join(", "))
                };
                self.push_item(TranscriptKind::System, msg);
                self.refresh_sessions();
            }
            WorkerEvent::ConversationCleared => {
                self.clear_conversation();
                self.push_item(TranscriptKind::System, "Cleared conversation history.");
            }
            WorkerEvent::Info(msg) => {
                self.push_item(TranscriptKind::System, msg);
            }
            WorkerEvent::OnboardProbeResult(result) => match result {
                Ok(snap) => {
                    if let OverlayModal::Onboarding(ref mut st) = self.modal {
                        if snap.auth_required && snap.models.is_empty() {
                            st.step = OnboardingStep::EnterAuth {
                                url: snap.url,
                                protocol: snap.protocol,
                                error: snap.error,
                            };
                        } else if snap.models.is_empty() {
                            st.error_banner = snap.error.or(Some("No models discovered".into()));
                            st.step = OnboardingStep::EnterUrl;
                        } else {
                            let friendly = derive_friendly_endpoint_name(&snap.protocol, &snap.url);
                            st.step = OnboardingStep::SelectModel {
                                url: snap.url,
                                protocol: snap.protocol,
                                endpoint_name: friendly,
                                models: snap.models,
                                classified_models: snap.classified_models,
                                cursor: 0,
                            };
                            st.error_banner = None;
                        }
                    }
                }
                Err(e) => {
                    if let OverlayModal::Onboarding(ref mut st) = self.modal {
                        st.error_banner = Some(e);
                        st.step = OnboardingStep::EnterUrl;
                    }
                }
            },
            WorkerEvent::OnboardSaved(result) => match result {
                Ok(info) => {
                    self.modal = OverlayModal::None;
                    self.attention_reason = None;
                    self.doctor_dot = "ok".into();
                    self.provider_label = info.provider;
                    self.model_label = info.model;
                    self.context_window = info.context_window;
                    if !info.route_label.is_empty() {
                        self.route_label = info.route_label;
                    }
                    self.push_item(TranscriptKind::System, info.summary);
                    let configured = list_configured_models();
                    self.available_models = configured
                        .iter()
                        .map(|m| format!("{}/{}", m.provider, m.model))
                        .collect();
                    self.model_infos = configured
                        .iter()
                        .map(|m| ModelChoiceInfo {
                            display: format!("{} · {}", m.provider, m.model),
                            provider: m.provider.clone(),
                            model: m.model.clone(),
                            detail_id: m.endpoint_id.clone(),
                            endpoint_name: m.endpoint_name.clone(),
                            base_url: m.base_url.clone(),
                            capabilities: capability_tags(&m.capabilities),
                        })
                        .collect();
                    self.refresh_endpoints();
                    self.trigger_endpoint_probes(None);
                }
                Err(e) => {
                    if let OverlayModal::Onboarding(ref mut st) = self.modal {
                        st.error_banner = Some(e);
                        if matches!(st.step, OnboardingStep::Saving) {
                            st.step = OnboardingStep::EnterUrl;
                        }
                    }
                }
            },
            WorkerEvent::EndpointHealthUpdate {
                endpoint_id,
                status,
            } => {
                if endpoint_id == self.active_endpoint_id {
                    match &status {
                        EndpointHealthStatus::Online { latency_ms } => {
                            self.doctor_dot = "ok".into();
                            self.health_latency_ms = Some(*latency_ms);
                        }
                        EndpointHealthStatus::AuthError(_)
                        | EndpointHealthStatus::Offline(_)
                        | EndpointHealthStatus::InvalidConfig(_)
                        | EndpointHealthStatus::Empty
                        | EndpointHealthStatus::NoModel => {
                            self.doctor_dot = "down".into();
                            self.health_latency_ms = None;
                        }
                        EndpointHealthStatus::Checking => {
                            self.doctor_dot = "checking".into();
                            self.health_latency_ms = None;
                        }
                        _ => {}
                    }
                }
                self.endpoint_health.insert(endpoint_id, status);
            }
            WorkerEvent::ActiveEndpointChanged { endpoint_id } => {
                self.active_endpoint_id = endpoint_id.clone();
                self.doctor_dot = "checking".into();
                self.health_latency_ms = None;
                if !endpoint_id.is_empty() {
                    self.endpoint_health
                        .insert(endpoint_id, EndpointHealthStatus::Checking);
                }
            }
            WorkerEvent::ModelSwitchAck { seq } => {
                if self
                    .pending_model_switch
                    .as_ref()
                    .is_some_and(|(s, _)| *s == seq)
                {
                    self.pending_model_switch = None;
                }
            }
            WorkerEvent::DoctorReport {
                ok,
                llm_ok,
                latency_ms,
                endpoint_id,
                report,
            } => {
                self.doctor_report = report;
                if llm_ok {
                    self.doctor_dot = "ok".into();
                    self.health_latency_ms = latency_ms;
                    if ok {
                        self.attention_reason = None;
                    }
                    if !endpoint_id.is_empty() {
                        if let Some(ms) = latency_ms {
                            self.endpoint_health.insert(
                                endpoint_id,
                                EndpointHealthStatus::Online { latency_ms: ms },
                            );
                        }
                    }
                } else {
                    self.doctor_dot = "down".into();
                    self.health_latency_ms = None;
                    if !endpoint_id.is_empty() {
                        self.endpoint_health.insert(
                            endpoint_id,
                            EndpointHealthStatus::Offline("doctor probe failed".into()),
                        );
                    }
                }
            }
        }
    }
}
