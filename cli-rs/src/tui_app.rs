//! Native Ratatui interactive TUI and line REPL replacing the Node/Ink UI.

use std::collections::HashSet;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, Paragraph, Wrap};
use ratatui::{Frame, Terminal};

use crate::agent::compaction::estimate_messages_tokens;
use crate::agent::jobs::JobManager;
use crate::agent::llm::list_configured_models;
use crate::agent::tool_preview::ApprovalRequest;
use crate::agent::{self, AgentRuntimeContext, TurnHooks};
use crate::args::{Flags, Mode};
use crate::tui::approval_ui;
use crate::tui::tool_cards::{card_one_line, ToolRecord};

pub fn rust_tui_enabled() -> bool {
    if std::env::var("CHAMP_USE_INK_TUI")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        return false;
    }
    // Deprecated alias — prefer CHAMP_USE_INK_TUI=1
    !std::env::var("CHAMP_DISABLE_RUST_TUI")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuiTheme {
    Dark,
    Light,
}

impl TuiTheme {
    fn from_flag(s: Option<&str>) -> Self {
        match s.map(|x| x.to_ascii_lowercase()).as_deref() {
            Some("light") => Self::Light,
            _ => Self::Dark,
        }
    }

    fn toggle(&self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::Dark,
        }
    }

    fn bg(&self) -> Color {
        match self {
            Self::Dark => Color::Rgb(15, 20, 30),
            Self::Light => Color::Rgb(249, 250, 251),
        }
    }

    fn fg(&self) -> Color {
        match self {
            Self::Dark => Color::Rgb(243, 244, 246),
            Self::Light => Color::Rgb(17, 24, 39),
        }
    }

    fn muted(&self) -> Color {
        match self {
            Self::Dark => Color::Rgb(156, 163, 175),
            Self::Light => Color::Rgb(75, 85, 99),
        }
    }

    fn accent(&self) -> Color {
        match self {
            Self::Dark => Color::Rgb(96, 165, 250),
            Self::Light => Color::Rgb(37, 99, 235),
        }
    }

    fn ok(&self) -> Color {
        match self {
            Self::Dark => Color::Rgb(74, 222, 128),
            Self::Light => Color::Rgb(22, 163, 74),
        }
    }

    fn warn(&self) -> Color {
        match self {
            Self::Dark => Color::Rgb(251, 191, 36),
            Self::Light => Color::Rgb(217, 119, 6),
        }
    }

    fn err(&self) -> Color {
        match self {
            Self::Dark => Color::Rgb(248, 113, 113),
            Self::Light => Color::Rgb(220, 38, 38),
        }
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
pub struct TranscriptItem {
    pub kind: TranscriptKind,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayModal {
    None,
    ModelPicker { cursor: usize },
    Settings { cursor: usize },
    Integrations,
    Sessions { cursor: usize },
    Jobs { cursor: usize },
    Plan,
    Details,
    Doctor,
    Audit,
    Policy,
    RoutingExplain,
    Onboarding,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelChoiceInfo {
    pub display: String,
    pub provider: String,
    pub model: String,
    pub detail_id: String,
}

#[derive(Debug, Clone)]
pub struct SessionRow {
    pub id: String,
    pub label: String,
    pub messages: usize,
}

#[derive(Debug)]
pub struct PendingApprovalState {
    pub request: ApprovalRequest,
    pub reply: mpsc::Sender<bool>,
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
    ToolResult {
        id: String,
        name: String,
        ok: bool,
        summary: String,
    },
    PlanUpdate(Vec<crate::agent::tools::TodoItem>),
    ApprovalRequest {
        request: ApprovalRequest,
        reply: mpsc::Sender<bool>,
    },
    AskUserRequest { question: String, options: Vec<String>, reply: mpsc::Sender<Option<String>> },
    TurnFinished {
        ok: bool,
        message: String,
        provider: String,
        model: String,
        context_window: usize,
        tokens_est: usize,
        mode_label: String,
        route_label: String,
    },
    Info(String),
}

pub enum WorkerCmd {
    Prompt(String),
    Slash(String),
    RunSetup,
    Quit,
}

fn terminal_auto_diagnostics(workspace: &Path) -> bool {
    if std::env::var("CHAMP_AUTO_DIAGNOSTICS")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        return true;
    }
    let path = workspace.join("config.yaml");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return false;
    };
    text.contains("autoDiagnostics: true") || text.contains("auto_diagnostics: true")
}

fn index_status_label(workspace: &Path) -> String {
    let cache = crate::index_cmd::index_cache_path(workspace);
    if crate::index_cmd::read_index_manifest(&cache).is_some() {
        "index: ready".into()
    } else {
        "index: none (run index --rebuild)".into()
    }
}

fn route_label_from_state() -> String {
    crate::routing_state::last_snapshot()
        .map(|s| format!("{} · {}/{}", s.task_type, s.provider, s.model))
        .unwrap_or_default()
}

fn job_rows(workspace: &Path) -> Vec<String> {
    JobManager::global()
        .list(Some(workspace))
        .into_iter()
        .map(|j| format!("{} [{}] pid={:?} {}", j.id, j.status, j.pid, j.command))
        .collect()
}

fn doctor_dot_label(_workspace: &Path) -> (String, String) {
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

fn scan_workspace_pick_files(workspace: &Path) -> Vec<String> {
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

pub struct TuiState {
    pub workspace: PathBuf,
    pub workspace_label: String,
    pub model_label: String,
    pub provider_label: String,
    pub mode_label: String,
    pub route_label: String,
    pub index_label: String,
    pub doctor_dot: String,
    pub doctor_report: String,
    pub policy_path: String,
    pub context_window: usize,
    pub tokens_est: usize,
    pub mcp_summary: String,
    pub lsp_summary: String,
    pub theme: TuiTheme,
    pub input: String,
    pub cursor_pos: usize,
    pub scroll_from_bottom: u16,
    pub transcript: Vec<TranscriptItem>,
    pub streaming_buf: String,
    pub reasoning_buf: String,
    pub busy: bool,
    pub tick: usize,
    pub modal: OverlayModal,
    pub show_technical_details: bool,
    pub pending_approval: Option<PendingApprovalState>,
    pub tool_records: Vec<ToolRecord>,
    pub tool_id_map: std::collections::HashMap<String, usize>,
    pub expanded_tool: Option<usize>,
    pub next_tool_card_id: u64,
    pub pending_question: Option<(String, Vec<String>, mpsc::Sender<Option<String>>)>,
    pub session_always_approve: bool,
    pub session_allowed_tools: HashSet<String>,
    pub should_quit: bool,
    pub available_models: Vec<String>,
    pub model_infos: Vec<ModelChoiceInfo>,
    pub available_sessions: Vec<SessionRow>,
    pub available_skills: Vec<(String, String)>,
    pub available_files: Vec<String>,
    pub autocomplete_cursor: usize,
    pub plan_items: Vec<crate::agent::tools::TodoItem>,
    pub changed_files: Vec<String>,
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
                },
            );
        }
        let sessions = crate::session::list_sessions(workspace)
            .unwrap_or_default()
            .into_iter()
            .map(|s| SessionRow {
                label: format!("{} · {} msgs", truncate_chars(&s.id, 12), s.messages),
                id: s.id,
                messages: s.messages,
            })
            .collect();
        let loaded_skills = crate::skills::load_cli_skills(workspace, false, None);
        let available_skills = loaded_skills
            .skills
            .into_iter()
            .map(|s| (s.name, s.description))
            .collect();
        let available_files = scan_workspace_pick_files(workspace);

        let mcp_statuses = ctx.mcp.statuses();
        let mcp_ok = mcp_statuses.iter().filter(|s| s.connected).count();
        let mcp_summary = format!("{mcp_ok}/{} connected", mcp_statuses.len());

        let mode_label = if ctx.read_only {
            "read-only"
        } else if ctx.auto_approve {
            "autonomous"
        } else {
            "supervised"
        }
        .to_string();

        let tokens_est = estimate_messages_tokens(&ctx.messages);
        let (doctor_dot, _) = doctor_dot_label(workspace);
        let policy_path = workspace
            .join(".champ")
            .join("policy.json")
            .display()
            .to_string();
        let needs_onboarding = configured.is_empty();
        let route_label = crate::routing_state::last_snapshot()
            .map(|s| format!("{} · {}", s.task_type, s.endpoint_id))
            .unwrap_or_else(|| ctx.endpoint.name.clone());

        let mut s = Self {
            workspace: workspace.to_path_buf(),
            workspace_label: workspace
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("workspace")
                .to_string(),
            model_label: ctx.endpoint.model.clone(),
            provider_label: ctx.endpoint.kind.as_str().to_string(),
            mode_label,
            route_label,
            index_label: index_status_label(workspace),
            doctor_dot,
            doctor_report: String::new(),
            policy_path,
            context_window: ctx.endpoint.capabilities.context_window,
            tokens_est,
            mcp_summary,
            lsp_summary: "lazy".into(),
            theme,
            input: String::new(),
            cursor_pos: 0,
            scroll_from_bottom: 0,
            transcript: vec![TranscriptItem {
                kind: TranscriptKind::System,
                text: "Champ native Rust TUI ready. Type a task, or /help, /model, /settings, /mcp, /plan, /details, /rewind, /quit.".into(),
            }],
            streaming_buf: String::new(),
            reasoning_buf: String::new(),
            busy: false,
            tick: 0,
            modal: if needs_onboarding {
                OverlayModal::Onboarding
            } else {
                OverlayModal::None
            },
            show_technical_details: false,
            pending_approval: None,
            tool_records: Vec::new(),
            tool_id_map: std::collections::HashMap::new(),
            expanded_tool: None,
            next_tool_card_id: 1,
            pending_question: None,
            session_always_approve: false,
            session_allowed_tools: HashSet::new(),
            should_quit: false,
            available_models: models,
            model_infos,
            available_sessions: sessions,
            available_skills,
            available_files,
            autocomplete_cursor: 0,
            plan_items: Vec::new(),
            changed_files: Vec::new(),
        };
        for tool in crate::allowlist::load_tools(workspace) {
            s.session_allowed_tools.insert(tool);
        }
        s
    }

    pub fn list_slash_commands(&self, query: &str) -> Vec<(String, String)> {
        let mut cmds: Vec<(String, String)> = vec![
            ("/help".into(), "Show commands & keybindings".into()),
            ("/model".into(), "Switch model mid-session".into()),
            ("/mode".into(), "Set permission profile".into()),
            ("/compact".into(), "Compact context window".into()),
            ("/session".into(), "Load or list sessions".into()),
            ("/rewind".into(), "Restore last file + message checkpoint".into()),
            ("/plan".into(), "Inspect current task plan".into()),
            ("/details".into(), "Show workspace runtime context".into()),
            ("/skill".into(), "Activate a skill".into()),
            ("/skills".into(), "List available skills".into()),
            ("/mcp".into(), "Inspect MCP servers".into()),
            ("/lsp".into(), "Inspect LSP status".into()),
            ("/plugins".into(), "List loaded plugins".into()),
            ("/jobs".into(), "List background jobs".into()),
            ("/clear".into(), "Clear conversation".into()),
            ("/quit".into(), "Exit Champ".into()),
        ];
        for (name, desc) in &self.available_skills {
            let cmd_name = format!("/{}", name.trim_start_matches('/'));
            cmds.push((cmd_name, format!("Skill: {desc}")));
        }
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return cmds;
        }
        cmds.into_iter()
            .filter(|(c, d)| c.to_ascii_lowercase().contains(&q) || d.to_ascii_lowercase().contains(&q))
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
        if self.input.starts_with('/') && !self.input.contains(' ') {
            return self
                .list_slash_commands(&self.input)
                .into_iter()
                .take(8)
                .map(|(c, d)| format!("{c}  — {d}"))
                .collect();
        }
        if let Some(last_tok) = self.input[..self.cursor_pos].split_whitespace().last() {
            if last_tok.starts_with('@') {
                return self.list_at_suggestions(last_tok);
            }
        }
        Vec::new()
    }

    pub fn apply_selected_autocomplete(&mut self) -> bool {
        if self.input.starts_with('/') && !self.input.contains(' ') {
            let matches = self.list_slash_commands(&self.input);
            let Some((cmd, _)) = matches.get(self.autocomplete_cursor.min(matches.len().saturating_sub(1))) else {
                return false;
            };
            self.input = format!("{cmd} ");
            self.cursor_pos = self.input.len();
            self.autocomplete_cursor = 0;
            return true;
        }
        let prefix_slice = &self.input[..self.cursor_pos];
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
                    let Some(chosen) = matches.get(self.autocomplete_cursor.min(matches.len().saturating_sub(1))) else {
                        return false;
                    };
                    let replacement = format!("{chosen} ");
                    self.input.replace_range(at_pos..self.cursor_pos, &replacement);
                    self.cursor_pos = at_pos + replacement.len();
                    self.autocomplete_cursor = 0;
                    return true;
                }
            }
        }
        false
    }

    pub fn push_item(&mut self, kind: TranscriptKind, text: impl Into<String>) {
        self.transcript.push(TranscriptItem {
            kind,
            text: text.into(),
        });
        self.scroll_from_bottom = 0;
    }

    pub fn apply_worker_event(&mut self, ev: WorkerEvent) {
        match ev {
            WorkerEvent::Delta(chunk) => {
                self.streaming_buf.push_str(&chunk);
                self.scroll_from_bottom = 0;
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
                    self.push_item(TranscriptKind::Assistant, buf);
                }
                if matches!(
                    name.as_str(),
                    "write_file" | "create_file" | "edit_file" | "apply_hunks" | "delete_file"
                ) {
                    if let Some(p) = path {
                        if !self.changed_files.contains(&p) {
                            self.changed_files.push(p);
                        }
                    }
                }
                let card_id = self.next_tool_card_id;
                self.next_tool_card_id += 1;
                let rec = ToolRecord::start(card_id, &name, &summary);
                let idx = self.tool_records.len();
                self.tool_records.push(rec);
                self.tool_id_map.insert(id, idx);
                let line = card_one_line(&self.tool_records[idx].to_card());
                self.push_item(TranscriptKind::Tool, line);
            }
            WorkerEvent::ToolResult {
                id,
                name,
                ok,
                summary,
            } => {
                if let Some(&idx) = self.tool_id_map.get(&id) {
                    if let Some(rec) = self.tool_records.get_mut(idx) {
                        rec.finish(ok, &summary);
                        let line = card_one_line(&rec.to_card());
                        self.push_item(
                            if ok {
                                TranscriptKind::Tool
                            } else {
                                TranscriptKind::Error
                            },
                            line,
                        );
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
                if matches!(
                    name.as_str(),
                    "wait_for_diagnostics" | "lsp_diagnostics"
                ) && summary.to_ascii_lowercase().contains("error")
                {
                    self.push_item(
                        TranscriptKind::System,
                        "⚠ LSP diagnostics reported errors — expand the tool card (Ctrl-E) for details.",
                    );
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
            WorkerEvent::PlanUpdate(items) => {
                self.plan_items = items;
            }
            WorkerEvent::ApprovalRequest { request, reply } => {
                let tool_name = request.tool_name.clone();
                if self.session_always_approve || self.session_allowed_tools.contains(&tool_name) {
                    let _ = reply.send(true);
                } else {
                    self.pending_approval = Some(PendingApprovalState { request, reply });
                }
            }
            WorkerEvent::AskUserRequest {
                question,
                options,
                reply,
            } => {
                self.pending_question = Some((question, options, reply));
            }
            WorkerEvent::TurnFinished {
                ok,
                message,
                provider,
                model,
                context_window,
                tokens_est,
                mode_label,
                route_label,
            } => {
                if !self.streaming_buf.is_empty() {
                    let buf = std::mem::take(&mut self.streaming_buf);
                    self.push_item(TranscriptKind::Assistant, buf);
                } else if !message.is_empty() {
                    self.push_item(
                        if ok {
                            TranscriptKind::Assistant
                        } else {
                            TranscriptKind::Error
                        },
                        message,
                    );
                }
                self.reasoning_buf.clear();
                self.busy = false;
                self.provider_label = provider;
                self.model_label = model;
                self.context_window = context_window;
                self.tokens_est = tokens_est;
                self.mode_label = mode_label;
                if !route_label.is_empty() {
                    self.route_label = route_label;
                }
                let (dot, _) = doctor_dot_label(&self.workspace);
                self.doctor_dot = dot;
                self.index_label = index_status_label(&self.workspace);
            }
            WorkerEvent::Info(msg) => {
                self.push_item(TranscriptKind::System, msg);
            }
        }
    }

    pub fn handle_key(
        &mut self,
        key: KeyEvent,
        cmd_tx: &mpsc::Sender<WorkerCmd>,
        abort_flag: &Arc<AtomicBool>,
    ) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('d')) {
            if let Some(pending) = self.pending_approval.take() {
                let _ = pending.reply.send(false);
            }
            if let Some((_, _, reply)) = self.pending_question.take() {
                let _ = reply.send(None);
            }
            if key.code == KeyCode::Char('d') {
                abort_flag.store(true, Ordering::SeqCst);
                self.should_quit = true;
                let _ = cmd_tx.send(WorkerCmd::Quit);
                return;
            }
            if self.busy {
                abort_flag.store(true, Ordering::SeqCst);
                self.push_item(TranscriptKind::System, "Aborting active turn…");
            } else if self.input.is_empty() {
                self.should_quit = true;
                let _ = cmd_tx.send(WorkerCmd::Quit);
            } else {
                self.input.clear();
                self.cursor_pos = 0;
            }
            return;
        }

        if let Some(pending) = self.pending_approval.take() {
            let tool_name = pending.request.tool_name.clone();
            if is_always_allow_approval_input(key) {
                if !tool_name.is_empty() {
                    self.session_allowed_tools.insert(tool_name.clone());
                    let _ = cmd_tx.send(WorkerCmd::Slash(format!("/allow-session {tool_name}")));
                    if matches!(key.code, KeyCode::Char('A')) {
                        if crate::allowlist::add_tool(&self.workspace, &tool_name).is_ok() {
                            self.push_item(
                                TranscriptKind::System,
                                format!("Persisted allow rule for '{tool_name}' in .champ/allowlist.json."),
                            );
                        }
                    } else {
                        self.push_item(
                            TranscriptKind::System,
                            format!("Always allowing '{tool_name}' for this session."),
                        );
                    }
                } else {
                    self.session_always_approve = true;
                    self.push_item(
                        TranscriptKind::System,
                        "Approved tool call (session allow).",
                    );
                }
                let _ = pending.reply.send(true);
                return;
            }
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    let _ = pending.reply.send(true);
                    self.push_item(TranscriptKind::System, "Approved tool call.");
                }
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                    let _ = pending.reply.send(false);
                    self.push_item(TranscriptKind::System, "Denied tool call.");
                }
                _ => {
                    self.pending_approval = Some(pending);
                }
            }
            return;
        }

        if let Some((q, opts, reply)) = self.pending_question.take() {
            match key.code {
                KeyCode::Esc => {
                    let _ = reply.send(None);
                    self.push_item(TranscriptKind::System, format!("Dismissed prompt: {q}"));
                }
                KeyCode::Enter => {
                    let ans = self.input.trim().to_string();
                    self.input.clear();
                    self.cursor_pos = 0;
                    let chosen = if ans.is_empty() {
                        opts.first().cloned()
                    } else {
                        Some(ans)
                    };
                    self.push_item(
                        TranscriptKind::System,
                        format!("Answered '{}': {}", q, chosen.as_deref().unwrap_or("(skipped)")),
                    );
                    let _ = reply.send(chosen);
                }
                KeyCode::Backspace => {
                    if self.cursor_pos > 0 && self.cursor_pos <= self.input.len() {
                        let prev = prev_char_boundary(&self.input, self.cursor_pos);
                        self.input.drain(prev..self.cursor_pos);
                        self.cursor_pos = prev;
                    }
                    self.pending_question = Some((q, opts, reply));
                }
                KeyCode::Char(c) => {
                    self.input.insert(self.cursor_pos, c);
                    self.cursor_pos += c.len_utf8();
                    self.pending_question = Some((q, opts, reply));
                }
                _ => {
                    self.pending_question = Some((q, opts, reply));
                }
            }
            return;
        }

        if self.modal != OverlayModal::None {
            self.handle_modal_key(key, cmd_tx);
            return;
        }

        if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('e') | KeyCode::Char('E')) {
            if !self.tool_records.is_empty() {
                let last = self.tool_records.len() - 1;
                self.expanded_tool = if self.expanded_tool == Some(last) {
                    None
                } else {
                    Some(last)
                };
            }
            return;
        }

        if self.expanded_tool.is_some() && matches!(key.code, KeyCode::Esc) {
            self.expanded_tool = None;
            return;
        }

        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('c') => {
                    if self.busy {
                        abort_flag.store(true, Ordering::SeqCst);
                        self.push_item(TranscriptKind::System, "Aborting active turn…");
                    } else if self.input.is_empty() {
                        self.should_quit = true;
                        let _ = cmd_tx.send(WorkerCmd::Quit);
                    } else {
                        self.input.clear();
                        self.cursor_pos = 0;
                    }
                    return;
                }
                KeyCode::Char('d') => {
                    abort_flag.store(true, Ordering::SeqCst);
                    self.should_quit = true;
                    let _ = cmd_tx.send(WorkerCmd::Quit);
                    return;
                }
                KeyCode::Char('p') => {
                    self.modal = OverlayModal::ModelPicker { cursor: 0 };
                    return;
                }
                KeyCode::Char('e') => {
                    self.modal = OverlayModal::Details;
                    return;
                }
                KeyCode::Char('l') => {
                    self.transcript.clear();
                    return;
                }
                _ => {}
            }
        }

        let ac_len = self.active_autocomplete().len();
        match key.code {
            KeyCode::F(1) => self.modal = OverlayModal::Onboarding,
            KeyCode::F(2) => self.modal = OverlayModal::ModelPicker { cursor: 0 },
            KeyCode::F(3) => self.modal = OverlayModal::Settings { cursor: 0 },
            KeyCode::F(4) => self.modal = OverlayModal::Integrations,
            KeyCode::F(5) => self.modal = OverlayModal::Plan,
            KeyCode::F(6) => self.modal = OverlayModal::Sessions { cursor: 0 },
            KeyCode::F(7) => self.modal = OverlayModal::Jobs { cursor: 0 },
            KeyCode::F(8) => self.modal = OverlayModal::RoutingExplain,
            KeyCode::F(9) => self.modal = OverlayModal::Audit,
            KeyCode::F(10) => self.modal = OverlayModal::Policy,
            KeyCode::F(12) => {
                let (_, report) = doctor_dot_label(&self.workspace);
                let (code, full, _) = crate::doctor_cmd::run_doctor(&self.workspace);
                self.doctor_report = if code == 0 {
                    full
                } else {
                    format!("{report}\n{full}")
                };
                self.modal = OverlayModal::Doctor;
            }
            KeyCode::Tab if ac_len > 0 => {
                self.apply_selected_autocomplete();
            }
            KeyCode::PageUp => {
                self.scroll_from_bottom = self.scroll_from_bottom.saturating_add(6);
            }
            KeyCode::PageDown => {
                self.scroll_from_bottom = self.scroll_from_bottom.saturating_sub(6);
            }
            KeyCode::Up => {
                if ac_len > 0 {
                    self.autocomplete_cursor = self.autocomplete_cursor.saturating_sub(1);
                } else {
                    self.scroll_from_bottom = self.scroll_from_bottom.saturating_add(1);
                }
            }
            KeyCode::Down => {
                if ac_len > 0 {
                    if self.autocomplete_cursor + 1 < ac_len {
                        self.autocomplete_cursor += 1;
                    }
                } else {
                    self.scroll_from_bottom = self.scroll_from_bottom.saturating_sub(1);
                }
            }
            KeyCode::Enter => {
                let text = self.input.trim().to_string();
                if text.is_empty() {
                    return;
                }
                self.input.clear();
                self.cursor_pos = 0;
                self.submit_text(&text, cmd_tx, abort_flag);
            }
            KeyCode::Backspace => {
                if self.cursor_pos > 0 && self.cursor_pos <= self.input.len() {
                    let prev = prev_char_boundary(&self.input, self.cursor_pos);
                    self.input.drain(prev..self.cursor_pos);
                    self.cursor_pos = prev;
                }
            }
            KeyCode::Left => {
                self.cursor_pos = prev_char_boundary(&self.input, self.cursor_pos);
            }
            KeyCode::Right => {
                self.cursor_pos = next_char_boundary(&self.input, self.cursor_pos);
            }
            KeyCode::Home => self.cursor_pos = 0,
            KeyCode::End => self.cursor_pos = self.input.len(),
            KeyCode::Char(c) => {
                self.input.insert(self.cursor_pos, c);
                self.cursor_pos += c.len_utf8();
            }
            _ => {}
        }
    }

    fn handle_modal_key(&mut self, key: KeyEvent, cmd_tx: &mpsc::Sender<WorkerCmd>) {
        match key.code {
            KeyCode::Esc => {
                self.modal = OverlayModal::None;
            }
            KeyCode::Char('d') | KeyCode::Char('D') => {
                self.show_technical_details = !self.show_technical_details;
            }
            KeyCode::Up => match &mut self.modal {
                OverlayModal::ModelPicker { cursor }
                | OverlayModal::Settings { cursor }
                | OverlayModal::Sessions { cursor }
                | OverlayModal::Jobs { cursor } => {
                    *cursor = cursor.saturating_sub(1);
                }
                OverlayModal::Integrations
                | OverlayModal::Plan
                | OverlayModal::Details
                | OverlayModal::Doctor
                | OverlayModal::Audit
                | OverlayModal::Policy
                | OverlayModal::RoutingExplain
                | OverlayModal::Onboarding
                | OverlayModal::None => {}
            },
            KeyCode::Down => match &mut self.modal {
                OverlayModal::ModelPicker { cursor } => {
                    if *cursor + 1 < self.available_models.len() {
                        *cursor += 1;
                    }
                }
                OverlayModal::Settings { cursor } => {
                    if *cursor + 1 < 4 {
                        *cursor += 1;
                    }
                }
                OverlayModal::Sessions { cursor } => {
                    if *cursor + 1 < self.available_sessions.len() {
                        *cursor += 1;
                    }
                }
                OverlayModal::Jobs { cursor } => {
                    let n = job_rows(&self.workspace).len();
                    if *cursor + 1 < n {
                        *cursor += 1;
                    }
                }
                OverlayModal::Integrations
                | OverlayModal::Plan
                | OverlayModal::Details
                | OverlayModal::Doctor
                | OverlayModal::Audit
                | OverlayModal::Policy
                | OverlayModal::RoutingExplain
                | OverlayModal::Onboarding
                | OverlayModal::None => {}
            },
            KeyCode::Char('k') | KeyCode::Char('K') => {
                if let OverlayModal::Sessions { cursor } = &self.modal {
                    if let Some(row) = self.available_sessions.get(*cursor).cloned() {
                        match crate::session::delete_session(&self.workspace, &row.id) {
                            Ok(()) => {
                                self.available_sessions.retain(|s| s.id != row.id);
                                self.push_item(
                                    TranscriptKind::System,
                                    format!("Deleted session {}.", row.id),
                                );
                            }
                            Err(e) => {
                                self.push_item(TranscriptKind::System, format!("Delete failed: {e}"));
                            }
                        }
                    }
                    return;
                }
            }
            KeyCode::Char('x') | KeyCode::Char('X') => {
                if let OverlayModal::Jobs { cursor } = &self.modal {
                    let rows = job_rows(&self.workspace);
                    if let Some(line) = rows.get(*cursor) {
                        let id = line.split_whitespace().next().unwrap_or("");
                        if !id.is_empty() {
                            let _ = cmd_tx.send(WorkerCmd::Slash(format!("/kill-job {id}")));
                            self.modal = OverlayModal::Jobs { cursor: *cursor };
                            return;
                        }
                    }
                }
            }
            KeyCode::Enter => {
                let current = self.modal.clone();
                self.modal = OverlayModal::None;
                match current {
                    OverlayModal::ModelPicker { cursor } => {
                        if let Some(m) = self.available_models.get(cursor).cloned() {
                            let _ = cmd_tx.send(WorkerCmd::Slash(format!("/model {m}")));
                        }
                    }
                    OverlayModal::Settings { cursor } => match cursor {
                        0 => {
                            let _ = cmd_tx.send(WorkerCmd::Slash("/mode read-only".into()));
                        }
                        1 => {
                            let _ = cmd_tx.send(WorkerCmd::Slash("/mode supervised".into()));
                        }
                        2 => {
                            let _ = cmd_tx.send(WorkerCmd::Slash("/mode autonomous".into()));
                        }
                        3 => {
                            self.theme = self.theme.toggle();
                            self.push_item(
                                TranscriptKind::System,
                                format!("Switched theme to {:?}", self.theme),
                            );
                        }
                        _ => {}
                    },
                    OverlayModal::Sessions { cursor } => {
                        if let Some(row) = self.available_sessions.get(cursor).cloned() {
                            let _ = cmd_tx.send(WorkerCmd::Slash(format!("/session {}", row.id)));
                        }
                    }
                    OverlayModal::Onboarding => {
                        let _ = cmd_tx.send(WorkerCmd::RunSetup);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    pub fn submit_text(
        &mut self,
        text: &str,
        cmd_tx: &mpsc::Sender<WorkerCmd>,
        abort_flag: &Arc<AtomicBool>,
    ) {
        if text == "/quit" || text == "/exit" {
            abort_flag.store(true, Ordering::SeqCst);
            self.should_quit = true;
            let _ = cmd_tx.send(WorkerCmd::Quit);
            return;
        }
        if text == "/model" {
            self.modal = OverlayModal::ModelPicker { cursor: 0 };
            return;
        }
        if text == "/settings" {
            self.modal = OverlayModal::Settings { cursor: 0 };
            return;
        }
        if text == "/sessions" {
            self.modal = OverlayModal::Sessions { cursor: 0 };
            return;
        }
        if text == "/mcp" || text == "/lsp" {
            self.modal = OverlayModal::Integrations;
            return;
        }
        if text == "/plan" {
            self.modal = OverlayModal::Plan;
            return;
        }
        if text == "/details" {
            self.modal = OverlayModal::Details;
            return;
        }
        if text == "/theme" {
            self.theme = self.theme.toggle();
            self.push_item(TranscriptKind::System, format!("Theme: {:?}", self.theme));
            return;
        }
        if text == "/clear" {
            if self.busy {
                self.push_item(
                    TranscriptKind::System,
                    "Cannot clear while a turn is running — press Ctrl+C first.",
                );
                return;
            }
            self.transcript.clear();
            let _ = cmd_tx.send(WorkerCmd::Slash("/clear".into()));
            return;
        }
        if text.starts_with('/') {
            let _ = cmd_tx.send(WorkerCmd::Slash(text.to_string()));
            return;
        }
        if self.busy {
            self.push_item(
                TranscriptKind::System,
                "Agent is currently busy — press Ctrl+C to abort first.",
            );
            return;
        }
        self.push_item(TranscriptKind::User, text.to_string());
        self.busy = true;
        self.streaming_buf.clear();
        abort_flag.store(false, Ordering::SeqCst);
        let _ = cmd_tx.send(WorkerCmd::Prompt(text.to_string()));
    }
}

fn prev_char_boundary(s: &str, idx: usize) -> usize {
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

fn next_char_boundary(s: &str, idx: usize) -> usize {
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

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = s.chars().take(keep).collect();
    out.push('…');
    out
}

fn context_rail_lines<'a>(state: &TuiState) -> Vec<Line<'a>> {
    let t = state.theme;
    let pct = if state.context_window > 0 {
        ((state.tokens_est * 100) / state.context_window).min(100)
    } else {
        0
    };
    let mut lines = vec![
        Line::from(vec![
            Span::styled("Workspace: ", Style::default().fg(t.muted())),
            Span::styled(state.workspace_label.clone(), Style::default().fg(t.fg()).add_modifier(Modifier::BOLD)),
        ]),
        Line::from(vec![
            Span::styled("Model: ", Style::default().fg(t.muted())),
            Span::styled(
                truncate_chars(&format!("{} · {}", state.provider_label, state.model_label), 24),
                Style::default().fg(t.accent()),
            ),
        ]),
        Line::from(vec![
            Span::styled("Mode: ", Style::default().fg(t.muted())),
            Span::styled(state.mode_label.clone(), Style::default().fg(t.warn())),
        ]),
        Line::from(vec![
            Span::styled("Context: ", Style::default().fg(t.muted())),
            Span::styled(format!("{pct}% ({}t)", state.tokens_est), Style::default().fg(t.fg())),
        ]),
        Line::from(vec![
            Span::styled("MCP: ", Style::default().fg(t.muted())),
            Span::styled(state.mcp_summary.clone(), Style::default().fg(t.fg())),
        ]),
        Line::from(vec![
            Span::styled("LSP: ", Style::default().fg(t.muted())),
            Span::styled(state.lsp_summary.clone(), Style::default().fg(t.fg())),
        ]),
        Line::from(vec![
            Span::styled("Route: ", Style::default().fg(t.muted())),
            Span::styled(
                truncate_chars(&state.route_label, 28),
                Style::default().fg(t.accent()),
            ),
        ]),
        Line::from(vec![
            Span::styled("Index: ", Style::default().fg(t.muted())),
            Span::styled(state.index_label.clone(), Style::default().fg(t.fg())),
        ]),
        Line::from(""),
        Line::from(Span::styled("Plan", Style::default().fg(t.accent()).add_modifier(Modifier::BOLD))),
    ];
    if state.plan_items.is_empty() {
        lines.push(Line::from(Span::styled(
            "  (no active plan)",
            Style::default().fg(t.muted()),
        )));
    } else {
        for item in state.plan_items.iter().take(6) {
            let icon = match item.status.as_str() {
                "completed" => "✓",
                "in_progress" => "▶",
                _ => "○",
            };
            lines.push(Line::from(Span::styled(
                format!(" {icon} {}", truncate_chars(&item.content, 28)),
                Style::default().fg(t.fg()),
            )));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Changed Files",
        Style::default().fg(t.accent()).add_modifier(Modifier::BOLD),
    )));
    if state.changed_files.is_empty() {
        lines.push(Line::from(Span::styled(
            "  (none recorded)",
            Style::default().fg(t.muted()),
        )));
    } else {
        for f in state.changed_files.iter().take(6) {
            lines.push(Line::from(Span::styled(
                format!(" • {}", truncate_chars(f, 28)),
                Style::default().fg(t.fg()),
            )));
        }
    }
    lines
}

fn draw_ui(f: &mut Frame, state: &TuiState) {
    let t = state.theme;
    let area = f.area();
    let root_bg = Block::default().style(Style::default().bg(t.bg()).fg(t.fg()));
    f.render_widget(root_bg, area);

    let compact = area.width < 80;
    let wide = area.width >= 100;

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(4),
            Constraint::Length(1),
            Constraint::Length(3),
        ])
        .split(area);

    let ctx_pct = if state.context_window > 0 {
        ((state.tokens_est * 100) / state.context_window).min(100)
    } else {
        0
    };
    let max_model_chars = if compact { 16 } else { 32 };
    let header_line = if compact {
        Line::from(vec![
            Span::styled(
                " CHAMP ",
                Style::default()
                    .fg(Color::Black)
                    .bg(t.accent())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(
                truncate_chars(&state.model_label, max_model_chars),
                Style::default().fg(t.accent()),
            ),
            Span::styled(
                format!(" | {} | {}%", state.mode_label, ctx_pct),
                Style::default().fg(t.muted()),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(
                " CHAMP ",
                Style::default()
                    .fg(Color::Black)
                    .bg(t.accent())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(
                format!("{} ", truncate_chars(&state.workspace_label, 20)),
                Style::default().fg(t.fg()).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    "| {}/{} ",
                    state.provider_label,
                    truncate_chars(&state.model_label, max_model_chars)
                ),
                Style::default().fg(t.accent()),
            ),
            Span::styled(
                format!("| mode:{} ", state.mode_label),
                Style::default().fg(t.warn()),
            ),
            Span::styled(
                format!("| ctx:{}% ", ctx_pct),
                Style::default().fg(t.muted()),
            ),
            Span::styled(
                format!("| mcp:{}", state.mcp_summary),
                Style::default().fg(t.muted()),
            ),
        ])
    };
    let header = Paragraph::new(header_line).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(t.muted())),
    );
    f.render_widget(header, chunks[0]);

    let (chat_area, rail_area) = if wide {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(72), Constraint::Length(36)])
            .split(chunks[1]);
        (cols[0], Some(cols[1]))
    } else {
        (chunks[1], None)
    };

    // Transcript lines
    let mut lines: Vec<Line> = Vec::new();
    for item in &state.transcript {
        let (prefix, color) = match item.kind {
            TranscriptKind::User => ("You: ", t.accent()),
            TranscriptKind::Assistant => ("Champ: ", t.ok()),
            TranscriptKind::Tool => ("  ", t.muted()),
            TranscriptKind::System => ("[sys] ", t.warn()),
            TranscriptKind::Error => ("[err] ", t.err()),
        };
        for (i, l) in item.text.lines().enumerate() {
            if i == 0 {
                lines.push(Line::from(vec![
                    Span::styled(prefix, Style::default().fg(color).add_modifier(Modifier::BOLD)),
                    Span::styled(l.to_string(), Style::default().fg(t.fg())),
                ]));
            } else {
                lines.push(Line::from(Span::styled(
                    format!("  {l}"),
                    Style::default().fg(t.fg()),
                )));
            }
        }
        lines.push(Line::from(""));
    }
    if !state.reasoning_buf.is_empty() && state.busy {
        lines.push(Line::from(vec![
            Span::styled("[thinking] ", Style::default().fg(t.muted())),
            Span::styled(
                truncate_chars(&state.reasoning_buf, 120),
                Style::default().fg(t.muted()),
            ),
        ]));
    }
    if !state.streaming_buf.is_empty() {
        for (i, l) in state.streaming_buf.lines().enumerate() {
            if i == 0 {
                lines.push(Line::from(vec![
                    Span::styled(
                        "Champ: ",
                        Style::default().fg(t.ok()).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(l.to_string(), Style::default().fg(t.fg())),
                ]));
            } else {
                lines.push(Line::from(Span::styled(
                    format!("  {l}"),
                    Style::default().fg(t.fg()),
                )));
            }
        }
    }

    let inner_h = chat_area.height.saturating_sub(2) as usize;
    let total_lines = lines.len();
    let max_scroll = total_lines.saturating_sub(inner_h) as u16;
    let scroll_top = max_scroll.saturating_sub(state.scroll_from_bottom.min(max_scroll));
    let transcript = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll((scroll_top, 0))
        .block(
            Block::default()
                .title(if compact { " Chat " } else { " Transcript (PgUp/PgDn scroll) " })
                .borders(Borders::ALL)
                .border_style(Style::default().fg(t.muted())),
        );
    f.render_widget(transcript, chat_area);

    if let Some(ra) = rail_area {
        let rail = Paragraph::new(context_rail_lines(state))
            .wrap(Wrap { trim: false })
            .block(
                Block::default()
                    .title(" Workspace Context ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
        f.render_widget(rail, ra);
    }

    // Status bar
    let spinner = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];
    let status_text = if state.busy {
        if compact {
            format!(" {} Running… (Ctrl+C abort)", spinner[state.tick % spinner.len()])
        } else {
            format!(
                " {} Running… (Ctrl+C abort) | F2 Models  F3 Settings  F5 Plan  Ctrl+E Details",
                spinner[state.tick % spinner.len()]
            )
        }
    } else if compact {
        format!(
            " Ready | ●{} | F6 Sess F7 Jobs | /help",
            state.doctor_dot.chars().next().unwrap_or('?')
        )
    } else {
        format!(
            " Ready | doctor:{} | F1 Setup F6 Sessions F7 Jobs F8 Route F9 Audit F10 Policy F12 Doctor | Ctrl+E tools",
            state.doctor_dot
        )
    };
    f.render_widget(
        Paragraph::new(status_text).style(Style::default().fg(t.muted())),
        chunks[2],
    );

    // Input box
    let input = Paragraph::new(state.input.as_str()).block(
        Block::default()
            .title(" Prompt (/ commands, @ files) ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(t.accent())),
    );
    f.render_widget(input, chunks[3]);
    let cursor_col = chunks[3]
        .x
        .saturating_add(1 + state.input[..state.cursor_pos].chars().count() as u16)
        .min(chunks[3].x.saturating_add(chunks[3].width.saturating_sub(2)));
    f.set_cursor_position((cursor_col, chunks[3].y + 1));

    // Inline slash / @ autocomplete overlay anchored above prompt
    let ac_items = state.active_autocomplete();
    if !ac_items.is_empty() && area.height >= 12 {
        let h = (ac_items.len() as u16 + 2).min(chunks[1].height.max(4));
        let popup = Rect::new(
            chunks[3].x,
            chunks[3].y.saturating_sub(h),
            chunks[3].width.min(72),
            h,
        );
        f.render_widget(Clear, popup);
        let list_items: Vec<ListItem> = ac_items
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let prefix = if i == state.autocomplete_cursor { "▶ " } else { "  " };
                ListItem::new(format!("{prefix}{s}"))
            })
            .collect();
        let ac_list = List::new(list_items).block(
            Block::default()
                .title(" Suggestions (Tab=Complete) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(t.accent())),
        );
        f.render_widget(ac_list, popup);
    }

    if let Some(idx) = state.expanded_tool {
        if let Some(rec) = state.tool_records.get(idx) {
            let popup = centered_rect(if compact { 92 } else { 75 }, 50, area);
            f.render_widget(Clear, popup);
            let card = rec.to_card();
            let body = format!(
                "{}\n\nSummary: {}\n\nOutput:\n{}",
                card_one_line(&card),
                rec.args_summary,
                rec.output_tail
            );
            let modal = Paragraph::new(body)
                .wrap(Wrap { trim: false })
                .block(
                    Block::default()
                        .title(" Tool details (Ctrl-E close, Esc) ")
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(t.accent())),
                );
            f.render_widget(modal, popup);
            return;
        }
    }

    // Modals
    if let Some(pending) = &state.pending_approval {
        let popup = centered_rect(if compact { 92 } else { 70 }, 55, area);
        f.render_widget(Clear, popup);
        let lines = approval_ui::approval_lines(
            &pending.request,
            &state.mode_label,
            popup.width as usize,
        );
        let modal = Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(
                Block::default()
                    .title(" Approval Required ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.warn())),
            );
        f.render_widget(modal, popup);
        return;
    }

    if let Some((question, options, _)) = &state.pending_question {
        let popup = centered_rect(if compact { 92 } else { 70 }, 40, area);
        f.render_widget(Clear, popup);
        let opts_line = if options.is_empty() {
            String::new()
        } else {
            format!("\nOptions: {}", options.join(", "))
        };
        let modal = Paragraph::new(format!(
            "{question}{opts_line}\n\nAnswer: {}\n\n[Enter] Submit   [Esc] Dismiss",
            state.input
        ))
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .title(" Question from Agent ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(t.accent())),
        );
        f.render_widget(modal, popup);
        return;
    }

    match &state.modal {
        OverlayModal::None => {}
        OverlayModal::ModelPicker { cursor } => {
            let popup = centered_rect(if compact { 90 } else { 65 }, 55, area);
            f.render_widget(Clear, popup);
            let items: Vec<ListItem> = state
                .model_infos
                .iter()
                .enumerate()
                .map(|(i, info)| {
                    let prefix = if i == *cursor { "▶ " } else { "  " };
                    let text = if state.show_technical_details {
                        format!(
                            "{prefix}[{}] {}",
                            truncate_chars(&info.detail_id, 20),
                            truncate_chars(&info.display, (popup.width as usize).saturating_sub(28))
                        )
                    } else {
                        format!(
                            "{prefix}{}",
                            truncate_chars(&info.display, (popup.width as usize).saturating_sub(6))
                        )
                    };
                    ListItem::new(text)
                })
                .collect();
            let list = List::new(items).block(
                Block::default()
                    .title(" Select Model (Enter=Switch, d=Details, Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
            f.render_widget(list, popup);
        }
        OverlayModal::Settings { cursor } => {
            let popup = centered_rect(if compact { 90 } else { 60 }, 45, area);
            f.render_widget(Clear, popup);
            let opts = [
                "Permission Mode: read-only",
                "Permission Mode: supervised",
                "Permission Mode: autonomous",
                "Toggle Theme (Dark / Light)",
            ];
            let items: Vec<ListItem> = opts
                .iter()
                .enumerate()
                .map(|(i, label)| {
                    let prefix = if i == *cursor { "▶ " } else { "  " };
                    ListItem::new(format!("{prefix}{label}"))
                })
                .collect();
            let list = List::new(items).block(
                Block::default()
                    .title(" Settings (Enter=Apply, Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
            f.render_widget(list, popup);
        }
        OverlayModal::Sessions { cursor } => {
            let popup = centered_rect(if compact { 90 } else { 65 }, 55, area);
            f.render_widget(Clear, popup);
            let items: Vec<ListItem> = if state.available_sessions.is_empty() {
                vec![ListItem::new("  (no saved sessions in .champ/sessions)")]
            } else {
                state
                    .available_sessions
                    .iter()
                    .enumerate()
                    .map(|(i, row)| {
                        let prefix = if i == *cursor { "▶ " } else { "  " };
                        let label = if state.show_technical_details {
                            format!("{prefix}{} · {}", row.id, row.messages)
                        } else {
                            format!("{prefix}{}", row.label)
                        };
                        ListItem::new(label)
                    })
                    .collect()
            };
            let list = List::new(items).block(
                Block::default()
                    .title(" Sessions (Enter=Resume, k=Delete, d=IDs, Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
            f.render_widget(list, popup);
        }
        OverlayModal::Integrations => {
            let popup = centered_rect(if compact { 90 } else { 70 }, 50, area);
            f.render_widget(Clear, popup);
            let info = if state.show_technical_details {
                format!(
                    "MCP Servers: {}\nLSP Servers: {}\nRoute: {}\nWorkspace: {}\n\nPress d for summary, Esc to close.",
                    state.mcp_summary, state.lsp_summary, state.route_label, state.workspace_label
                )
            } else {
                format!(
                    "MCP Servers: {}\nLSP Servers: {}\nWorkspace: {}\n\nPress d for details, Esc to close.",
                    state.mcp_summary, state.lsp_summary, state.workspace_label
                )
            };
            let p = Paragraph::new(info).wrap(Wrap { trim: false }).block(
                Block::default()
                    .title(" Integrations (MCP / LSP) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
            f.render_widget(p, popup);
        }
        OverlayModal::Plan => {
            let popup = centered_rect(if compact { 92 } else { 70 }, 55, area);
            f.render_widget(Clear, popup);
            let items: Vec<ListItem> = if state.plan_items.is_empty() {
                vec![ListItem::new("  No plan items recorded yet (todo_write updates appear here).")]
            } else {
                state
                    .plan_items
                    .iter()
                    .map(|item| {
                        let mark = match item.status.as_str() {
                            "completed" => "[✓]",
                            "in_progress" => "[▶]",
                            _ => "[ ]",
                        };
                        ListItem::new(format!("  {mark} {}", item.content))
                    })
                    .collect()
            };
            let list = List::new(items).block(
                Block::default()
                    .title(" Active Plan (Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
            f.render_widget(list, popup);
        }
        OverlayModal::Details => {
            let popup = centered_rect(if compact { 92 } else { 70 }, 65, area);
            f.render_widget(Clear, popup);
            let p = Paragraph::new(context_rail_lines(state))
                .wrap(Wrap { trim: false })
                .block(
                    Block::default()
                        .title(" Workspace Context Details (Esc=Close) ")
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(t.accent())),
                );
            f.render_widget(p, popup);
        }
        OverlayModal::Jobs { cursor } => {
            let popup = centered_rect(if compact { 92 } else { 70 }, 55, area);
            f.render_widget(Clear, popup);
            let rows = job_rows(&state.workspace);
            let items: Vec<ListItem> = if rows.is_empty() {
                vec![ListItem::new("  No background jobs (.champ/jobs).")]
            } else {
                rows.iter()
                    .enumerate()
                    .map(|(i, row)| {
                        let prefix = if i == *cursor { "▶ " } else { "  " };
                        ListItem::new(format!("{prefix}{row}"))
                    })
                    .collect()
            };
            let list = List::new(items).block(
                Block::default()
                    .title(" Background jobs (x=Kill, Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
            f.render_widget(list, popup);
        }
        OverlayModal::Doctor => {
            let popup = centered_rect(if compact { 92 } else { 75 }, 65, area);
            f.render_widget(Clear, popup);
            let body = if state.doctor_report.is_empty() {
                "Press F12 to refresh doctor report.".into()
            } else {
                state.doctor_report.clone()
            };
            let p = Paragraph::new(body).wrap(Wrap { trim: false }).block(
                Block::default()
                    .title(" Champ Doctor (F12=Refresh, Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.ok())),
            );
            f.render_widget(p, popup);
        }
        OverlayModal::Audit => {
            let popup = centered_rect(if compact { 92 } else { 75 }, 60, area);
            f.render_widget(Clear, popup);
            let status = crate::audit_log::hash_chain_status(&state.workspace);
            let events = crate::audit_log::tail_events(&state.workspace, 20);
            let body = if events.is_empty() {
                format!("No audit events yet.\nIntegrity: {status}\n")
            } else {
                let mut lines = vec![format!("Integrity: {status}")];
                for e in events {
                    lines.push(format!(
                        "{}  {}  {}  {}  {}",
                        e.at,
                        e.tool,
                        e.policy,
                        e.outcome,
                        e.detail.as_deref().unwrap_or("")
                    ));
                }
                lines.join("\n")
            };
            let p = Paragraph::new(body).wrap(Wrap { trim: false }).block(
                Block::default()
                    .title(" Audit tail (F9, Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.warn())),
            );
            f.render_widget(p, popup);
        }
        OverlayModal::Policy => {
            let popup = centered_rect(if compact { 92 } else { 70 }, 55, area);
            f.render_widget(Clear, popup);
            let (code, text, _) = crate::policy_cmd::run_policy(&state.workspace, false);
            let body = format!(
                "Active permission profile: {}\nPolicy file: {}\n\n{}\n(exit code {})\n",
                state.mode_label, state.policy_path, text, code
            );
            let p = Paragraph::new(body).wrap(Wrap { trim: false }).block(
                Block::default()
                    .title(" Policy snapshot (F10, Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.warn())),
            );
            f.render_widget(p, popup);
        }
        OverlayModal::RoutingExplain => {
            let popup = centered_rect(if compact { 92 } else { 70 }, 45, area);
            f.render_widget(Clear, popup);
            let body = crate::routing_state::explain_text();
            let p = Paragraph::new(body).wrap(Wrap { trim: false }).block(
                Block::default()
                    .title(" Routing explain (F8, Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
            f.render_widget(p, popup);
        }
        OverlayModal::Onboarding => {
            let popup = centered_rect(if compact { 92 } else { 65 }, 40, area);
            f.render_widget(Clear, popup);
            let body = "No LLM providers configured yet.\n\n\
                [Enter] Run quick setup (`champ setup --yes --ollama`)\n\
                [Esc] Dismiss and configure manually (`champ provider` / docs)\n\
                [F1] Reopen this panel";
            let p = Paragraph::new(body).wrap(Wrap { trim: false }).block(
                Block::default()
                    .title(" First-run setup ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
            f.render_widget(p, popup);
        }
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

async fn handle_slash_command(
    ctx: &mut AgentRuntimeContext,
    raw: &str,
) -> String {
    let mut parts = raw.trim().splitn(2, char::is_whitespace);
    let cmd = parts.next().unwrap_or("");
    let arg = parts.next().unwrap_or("").trim();

    match cmd {
        "/help" => [
            "Commands:",
            "  /model <provider/model|model>   Switch model mid-session",
            "  /mode <read-only|supervised|autonomous>  Switch permission mode",
            "  /compact                        Compact context window now",
            "  /session <id>                   Load/resume saved session",
            "  /rewind [checkpoint-id]         Restore file checkpoint + conversation turn",
            "  /plan                           Open task plan modal",
            "  /details                        Open workspace context drawer",
            "  /skill <name>                   Inject skill instructions",
            "  /skills                         List available skills",
            "  /mcp                            Show MCP servers & tool counts",
            "  /lsp                            Show LSP server status",
            "  /plugins                        List loaded plugins",
            "  /jobs                           List background jobs",
            "  /clear                          Clear conversation context",
            "  /quit                           Exit",
        ]
        .join("\n"),
        "/rewind" => {
            let cp = if arg.is_empty() { None } else { Some(arg) };
            match ctx.rewind_last_turn(cp) {
                Ok(files) => {
                    if files.is_empty() {
                        "Rewound conversation turn cleanly.".into()
                    } else {
                        format!("Rewound turn and restored: {}", files.join(", "))
                    }
                }
                Err(e) => format!("rewind failed: {e}"),
            }
        }
        "/allow-session" => {
            if arg.is_empty() {
                "usage: /allow-session <tool>".into()
            } else {
                ctx.allow_tool_for_session(arg);
                format!("Session allow rule added for {arg}")
            }
        }
        "/model" => {
            if arg.is_empty() {
                let models = list_configured_models();
                if models.is_empty() {
                    format!("Current: {}/{}", ctx.endpoint.kind.as_str(), ctx.endpoint.model)
                } else {
                    models
                        .iter()
                        .map(|m| format!("{}/{}", m.provider, m.model))
                        .collect::<Vec<_>>()
                        .join("\n")
                }
            } else {
                match ctx.switch_model(arg) {
                    Ok(ep) => format!(
                        "Switched to {}/{} (ctx={} tokens)",
                        ep.kind.as_str(),
                        ep.model,
                        ep.capabilities.context_window
                    ),
                    Err(e) => format!("model switch failed: {e}"),
                }
            }
        }
        "/mode" => match ctx.set_permission_profile(arg) {
            Ok(()) => format!("Permission profile set to {arg}"),
            Err(e) => e,
        },
        "/compact" => {
            let report = ctx.compact(true).await;
            if report.compacted {
                format!(
                    "Compacted {} messages ({} -> {} est. tokens): {}",
                    report.dropped_count, report.tokens_before, report.tokens_after, report.summary
                )
            } else {
                "Nothing to compact yet.".into()
            }
        }
        "/session" => {
            if arg.is_empty() {
                crate::session::sessions_report(&ctx.workspace)
                    .unwrap_or_else(|e| format!("error: {e}"))
            } else {
                match ctx.load_session(arg) {
                    Ok(n) => format!("Resumed session '{arg}' ({n} messages)."),
                    Err(e) => format!("error: {e}"),
                }
            }
        }
        "/skill" => {
            if arg.is_empty() {
                "usage: /skill <name>".into()
            } else if let Some(sk) = crate::skills::resolve_skill(&ctx.workspace, arg, false) {
                if !sk.allowed_tools.is_empty() {
                    ctx.allowed_tools = Some(sk.allowed_tools);
                }
                ctx.messages.push(serde_json::json!({
                    "role": "system",
                    "content": format!("Active skill /{}:\n{}", sk.name, sk.body)
                }));
                format!("Activated skill /{}", sk.name)
            } else {
                format!("Skill not found: {arg}")
            }
        }
        "/skills" => {
            let loaded = crate::skills::load_cli_skills(&ctx.workspace, false, None);
            crate::skills::format_skill_list(&loaded.skills)
        }
        "/mcp" => {
            let statuses = ctx.mcp.statuses();
            if statuses.is_empty() {
                "No MCP servers configured.".into()
            } else {
                statuses
                    .iter()
                    .map(|s| {
                        format!(
                            "{} [{}] connected={} tools={}",
                            s.name, s.transport, s.connected, s.tool_count
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        "/lsp" => {
            let statuses = ctx.lsp.statuses().await;
            statuses
                .iter()
                .map(|s| format!("{} ({}) running={}", s.id, s.command, s.running))
                .collect::<Vec<_>>()
                .join("\n")
        }
        "/plugins" => {
            let (_, out, _) = crate::plugins::run_plugin_cli(&ctx.workspace, &["plugin".into(), "list".into()]);
            out.trim_end().to_string()
        }
        "/jobs" => {
            let jobs = JobManager::global().list(Some(&ctx.workspace));
            if jobs.is_empty() {
                "No background jobs.".into()
            } else {
                jobs.iter()
                    .map(|j| format!("{} [{}] {:?}", j.id, j.status, j.pid))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        "/kill-job" => {
            if arg.is_empty() {
                "usage: /kill-job <id>".into()
            } else {
                match JobManager::global().kill(arg) {
                    Ok(s) => format!("Killed job {} (status={}).", s.id, s.status),
                    Err(e) => format!("kill failed: {e}"),
                }
            }
        }
        "/clear" => {
            ctx.reset_conversation();
            "Cleared conversation history.".into()
        }
        other => {
            let skill_name = other.trim_start_matches('/');
            if let Some(sk) = crate::skills::resolve_skill(&ctx.workspace, skill_name, false) {
                if !sk.allowed_tools.is_empty() {
                    ctx.allowed_tools = Some(sk.allowed_tools);
                }
                ctx.messages.push(serde_json::json!({
                    "role": "system",
                    "content": format!("Active skill /{}:\n{}", sk.name, sk.body)
                }));
                format!("Activated skill /{}", sk.name)
            } else {
                format!("Unknown command: {other} (try /help)")
            }
        }
    }
}

fn current_mode_label(ctx: &AgentRuntimeContext) -> String {
    if ctx.read_only {
        "read-only"
    } else if ctx.auto_approve {
        "autonomous"
    } else {
        "supervised"
    }
    .to_string()
}

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let mut out = io::stdout();
        let _ = execute!(out, LeaveAlternateScreen, crossterm::cursor::Show);
    }
}

fn default_session_id() -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("rust_{ms}")
}

/// Run the full-screen Ratatui TUI synchronously.
pub fn run_tui_sync(workspace: &Path, flags: &Flags) -> i32 {
    let rt = tokio::runtime::Runtime::new().expect("tokio");
    let ep = match agent::resolve_flags_endpoint(flags) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("champ: {e}");
            return 1;
        }
    };
    let read_only = agent::permission_read_only(flags);
    let auto_approve = flags.yes || flags.permission_profile.as_deref() == Some("autonomous");
    let mut ctx = rt.block_on(AgentRuntimeContext::new(
        workspace,
        ep,
        read_only,
        auto_approve,
    ));
    if let Some(id) = flags.session.as_deref() {
        let _ = ctx.load_session(id);
    } else {
        ctx.session_id = Some(default_session_id());
    }

    let mut state = TuiState::new(workspace, &ctx, TuiTheme::from_flag(flags.theme.as_deref()));
    let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCmd>();
    let (ev_tx, ev_rx) = mpsc::channel::<WorkerEvent>();
    let abort_flag = Arc::new(AtomicBool::new(false));
    let abort_worker = Arc::clone(&abort_flag);
    let max_iter = flags.max_iterations.unwrap_or(40);

    let worker = std::thread::spawn(move || {
        let rt_w = tokio::runtime::Runtime::new().expect("tokio-worker");
        while let Ok(cmd) = cmd_rx.recv() {
            match cmd {
                WorkerCmd::Quit => break,
                WorkerCmd::RunSetup => {
                    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("champ"));
                    let status = std::process::Command::new(exe)
                        .args(["setup", "--yes", "--ollama"])
                        .current_dir(&ctx.workspace)
                        .status();
                    let info = match status {
                        Ok(s) if s.success() => {
                            "Quick setup finished. Run F12 (doctor) to verify LLM + embeddings."
                                .into()
                        }
                        Ok(s) => format!("Setup exited with status {s}."),
                        Err(e) => format!("Setup failed to start: {e}"),
                    };
                    let _ = ev_tx.send(WorkerEvent::Info(info));
                }
                WorkerCmd::Slash(s) => {
                    let info = rt_w.block_on(handle_slash_command(&mut ctx, &s));
                    let _ = ev_tx.send(WorkerEvent::Info(info));
                    let _ = ev_tx.send(WorkerEvent::TurnFinished {
                        ok: true,
                        message: String::new(),
                        provider: ctx.endpoint.kind.as_str().to_string(),
                        model: ctx.endpoint.model.clone(),
                        context_window: ctx.endpoint.capabilities.context_window,
                        tokens_est: estimate_messages_tokens(&ctx.messages),
                        mode_label: current_mode_label(&ctx),
                        route_label: route_label_from_state(),
                    });
                }
                WorkerCmd::Prompt(prompt) => {
                    let mut hooks = TurnHooks {
                        on_text: Some(Box::new({
                            let tx = ev_tx.clone();
                            move |chunk| {
                                let _ = tx.send(WorkerEvent::Delta(chunk.to_string()));
                            }
                        })),
                        on_reasoning: Some(Box::new({
                            let tx = ev_tx.clone();
                            move |chunk| {
                                let _ = tx.send(WorkerEvent::Reasoning(chunk.to_string()));
                            }
                        })),
                        on_tool_start: Some(Box::new({
                            let tx = ev_tx.clone();
                            move |tool_id, name, args| {
                                let path = args
                                    .get("path")
                                    .and_then(|v| v.as_str())
                                    .map(str::to_string);
                                let _ = tx.send(WorkerEvent::ToolStart {
                                    id: tool_id.to_string(),
                                    name: name.to_string(),
                                    summary: args.to_string(),
                                    path,
                                });
                            }
                        })),
                        on_tool_result: Some(Box::new({
                            let tx = ev_tx.clone();
                            move |tool_id, name, ok, out| {
                                let _ = tx.send(WorkerEvent::ToolResult {
                                    id: tool_id.to_string(),
                                    name: name.to_string(),
                                    ok,
                                    summary: out.to_string(),
                                });
                            }
                        })),
                        on_plan: Some(Box::new({
                            let tx = ev_tx.clone();
                            move |items| {
                                let _ = tx.send(WorkerEvent::PlanUpdate(items.to_vec()));
                            }
                        })),
                        on_ask_user: Some(Box::new({
                            let tx = ev_tx.clone();
                            move |question, options| {
                                let (rtx, rrx) = mpsc::channel();
                                let _ = tx.send(WorkerEvent::AskUserRequest {
                                    question: question.to_string(),
                                    options: options.to_vec(),
                                    reply: rtx,
                                });
                                rrx.recv().unwrap_or(None)
                            }
                        })),
                        approve: Some(Box::new({
                            let tx = ev_tx.clone();
                            move |req| {
                                let (rtx, rrx) = mpsc::channel();
                                let _ = tx.send(WorkerEvent::ApprovalRequest {
                                    request: req.clone(),
                                    reply: rtx,
                                });
                                rrx.recv().unwrap_or(false)
                            }
                        })),
                        abort: Some(Arc::clone(&abort_worker)),
                    };
                    let mut jsonl = None;
                    let sid = ctx.session_id.clone();
                    let res = rt_w.block_on(agent::run_loop_with_ctx(
                        &mut ctx,
                        &prompt,
                        sid.as_deref(),
                        max_iter,
                        false,
                        &mut hooks,
                        &mut jsonl,
                        Some(false),
                    ));
                    match res {
                        Ok((reply, status)) => {
                            if status != "cancelled" {
                                let _ = crate::session_log::append_agent_turn(
                                    &ctx.workspace,
                                    ctx.session_id.as_deref(),
                                    &ctx.endpoint.model,
                                    &prompt,
                                    &reply,
                                );
                            }
                            let _ = ev_tx.send(WorkerEvent::TurnFinished {
                                ok: true,
                                message: if status == "cancelled" {
                                    "Turn cancelled.".into()
                                } else {
                                    reply
                                },
                                provider: ctx.endpoint.kind.as_str().to_string(),
                                model: ctx.endpoint.model.clone(),
                                context_window: ctx.endpoint.capabilities.context_window,
                                tokens_est: estimate_messages_tokens(&ctx.messages),
                                mode_label: current_mode_label(&ctx),
                                route_label: route_label_from_state(),
                            });
                        }
                        Err(e) => {
                            let _ = ev_tx.send(WorkerEvent::TurnFinished {
                                ok: false,
                                message: e,
                                provider: ctx.endpoint.kind.as_str().to_string(),
                                model: ctx.endpoint.model.clone(),
                                context_window: ctx.endpoint.capabilities.context_window,
                                tokens_est: estimate_messages_tokens(&ctx.messages),
                                mode_label: current_mode_label(&ctx),
                                route_label: route_label_from_state(),
                            });
                        }
                    }
                }
            }
        }
        rt_w.block_on(ctx.shutdown());
    });

    if enable_raw_mode().is_err() {
        let _ = cmd_tx.send(WorkerCmd::Quit);
        let _ = worker.join();
        return run_repl_sync(workspace, flags);
    }
    let mut stdout = io::stdout();
    if execute!(stdout, EnterAlternateScreen).is_err() {
        let _ = disable_raw_mode();
        let _ = cmd_tx.send(WorkerCmd::Quit);
        let _ = worker.join();
        return run_repl_sync(workspace, flags);
    }
    let _term_guard = TerminalGuard;
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let mut out = io::stdout();
        let _ = execute!(out, LeaveAlternateScreen, crossterm::cursor::Show);
        prev_hook(info);
    }));

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = match Terminal::new(backend) {
        Ok(t) => t,
        Err(_) => {
            let _ = cmd_tx.send(WorkerCmd::Quit);
            let _ = worker.join();
            return 1;
        }
    };

    while !state.should_quit {
        while let Ok(ev) = ev_rx.try_recv() {
            state.apply_worker_event(ev);
        }
        state.tick = state.tick.wrapping_add(1);
        let _ = terminal.draw(|f| draw_ui(f, &state));

        if event::poll(Duration::from_millis(60)).unwrap_or(false) {
            if let Ok(Event::Key(key)) = event::read() {
                state.handle_key(key, &cmd_tx, &abort_flag);
            }
        }
    }

    abort_flag.store(true, Ordering::SeqCst);
    let _ = cmd_tx.send(WorkerCmd::Quit);
    let _ = worker.join();
    let killed = JobManager::global().kill_workspace(workspace);
    if killed > 0 {
        eprintln!("champ: terminated {killed} background job(s) on exit");
    }
    0
}

/// Interactive line REPL (`champ --repl`) for non-alt-screen or piped interactive use.
pub fn run_repl_sync(workspace: &Path, flags: &Flags) -> i32 {
    let rt = tokio::runtime::Runtime::new().expect("tokio");
    let ep = match agent::resolve_flags_endpoint(flags) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("champ: {e}");
            return 1;
        }
    };
    let read_only = agent::permission_read_only(flags);
    let auto_approve = flags.yes || flags.permission_profile.as_deref() == Some("autonomous");
    let mut ctx = rt.block_on(AgentRuntimeContext::new(
        workspace,
        ep,
        read_only,
        auto_approve,
    ));
    if let Some(id) = flags.session.as_deref() {
        let _ = ctx.load_session(id);
    } else {
        ctx.session_id = Some(default_session_id());
    }

    println!(
        "Champ REPL ({}/{}) — type /help or /exit",
        ctx.endpoint.kind.as_str(),
        ctx.endpoint.model
    );
    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    let max_iter = flags.max_iterations.unwrap_or(40);
    loop {
        print!("champ> ");
        let _ = io::stdout().flush();
        let Some(Ok(line)) = lines.next() else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == "/exit" || trimmed == "/quit" {
            break;
        }
        if trimmed.starts_with('/') {
            let msg = rt.block_on(handle_slash_command(&mut ctx, trimmed));
            println!("{msg}");
            continue;
        }
        let mut hooks = TurnHooks::default();
        let mut jsonl = None;
        let sid = ctx.session_id.clone();
        match rt.block_on(agent::run_loop_with_ctx(
            &mut ctx,
            trimmed,
            sid.as_deref(),
            max_iter,
            false,
            &mut hooks,
            &mut jsonl,
            Some(true),
        )) {
            Ok((reply, _)) => {
                let _ = crate::session_log::append_agent_turn(
                    workspace,
                    ctx.session_id.as_deref(),
                    &ctx.endpoint.model,
                    trimmed,
                    &reply,
                );
            }
            Err(e) => eprintln!("error: {e}"),
        }
    }
    rt.block_on(ctx.shutdown());
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::providers::{detect_capabilities, ProviderKind};

    #[test]
    fn rust_tui_respects_ink_escape_hatch() {
        let _guard = crate::security::TEST_ENV_LOCK.lock().unwrap();
        std::env::remove_var("CHAMP_USE_INK_TUI");
        std::env::remove_var("CHAMP_DISABLE_RUST_TUI");
        assert!(rust_tui_enabled());
        std::env::set_var("CHAMP_USE_INK_TUI", "1");
        assert!(!rust_tui_enabled());
        std::env::remove_var("CHAMP_USE_INK_TUI");
        std::env::set_var("CHAMP_DISABLE_RUST_TUI", "1");
        assert!(!rust_tui_enabled());
        std::env::remove_var("CHAMP_DISABLE_RUST_TUI");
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
        let mut st = TuiState::new(&ws, &ctx, TuiTheme::Dark);
        let (tx, rx) = mpsc::channel();
        let abort = Arc::new(AtomicBool::new(false));

        // 1. Dynamic /skill autocomplete & Tab completion
        assert!(st.list_slash_commands("/depl").iter().any(|(c, _)| c == "/deploy"));
        st.input = "/depl".into();
        st.cursor_pos = st.input.len();
        assert!(st.apply_selected_autocomplete());
        assert_eq!(st.input, "/deploy ");

        // 2. @ workspace file picker
        let at_hits = st.list_at_suggestions("@auth_tok");
        assert!(at_hits.iter().any(|s| s == "@src/auth_token.rs"));

        // 3. [a] Always (session) per-tool approval rule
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
        assert!(is_always_allow_approval_input(KeyEvent::from(KeyCode::Char('a'))));
        st.handle_key(KeyEvent::from(KeyCode::Char('a')), &tx, &abort);
        assert_eq!(rrx.recv().unwrap(), true);
        assert!(st.session_allowed_tools.contains("write_file"));
        assert!(matches!(rx.try_recv().unwrap(), WorkerCmd::Slash(s) if s == "/allow-session write_file"));

        // 4. PlanUpdate preserved even when ToolStart/ToolResult events arrive afterward
        st.apply_worker_event(WorkerEvent::PlanUpdate(vec![crate::agent::tools::TodoItem {
            id: "1".into(),
            content: "Migrate workspace rail".into(),
            status: "completed".into(),
        }]));
        st.apply_worker_event(WorkerEvent::ToolStart {
            id: "t1".into(),
            name: "edit_file".into(),
            summary: r#"{"path":"src/auth_token.rs"}"#.into(),
            path: Some("src/auth_token.rs".into()),
        });
        assert_eq!(st.plan_items.len(), 1);
        assert_eq!(st.plan_items[0].content, "Migrate workspace rail");
        assert_eq!(st.changed_files, vec!["src/auth_token.rs".to_string()]);

        // 5. Render across breakpoints (60, 80, 100, 120, 140) and short height (80x16)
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

        for (w, h, expect_rail) in [
            (60u16, 20u16, false),
            (80, 24, false),
            (80, 16, false),
            (100, 30, true),
            (120, 35, true),
            (140, 35, true),
        ] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| draw_ui(f, &st)).unwrap();
            let text = buffer_text(&term);
            assert_eq!(
                text.contains("Workspace Context"),
                expect_rail,
                "width={w} height={h} rail mismatch"
            );
            assert!(!text.contains("internal-ep-999"));
        }

        // Default ModelPicker hides internal endpoint IDs until 'd' toggles details
        st.modal = OverlayModal::ModelPicker { cursor: 0 };
        let mut term_mp = Terminal::new(TestBackend::new(100, 30)).unwrap();
        term_mp.draw(|f| draw_ui(f, &st)).unwrap();
        let hidden = buffer_text(&term_mp);
        assert!(!hidden.contains("internal-ep-999"));
        st.handle_key(KeyEvent::from(KeyCode::Char('d')), &tx, &abort);
        term_mp.draw(|f| draw_ui(f, &st)).unwrap();
        let shown = buffer_text(&term_mp);
        assert!(shown.contains("internal-ep-999"));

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

        // 1. Ctrl+C during active streaming deltas sets abort_flag immediately
        for cycle in 0..10 {
            abort.store(false, Ordering::SeqCst);
            st.submit_text(&format!("prompt {cycle}"), &tx, &abort);
            st.apply_worker_event(WorkerEvent::Delta("streaming token ".into()));
            assert!(st.busy);
            st.handle_key(ctrl_c, &tx, &abort);
            assert!(abort.load(Ordering::SeqCst));
            st.apply_worker_event(WorkerEvent::TurnFinished {
                ok: false,
                message: "Turn cancelled.".into(),
                provider: "ollama".into(),
                model: "llama3.2".into(),
                context_window: 128_000,
                tokens_est: 100,
                mode_label: "supervised".into(),
                route_label: String::new(),
            });
            assert!(!st.busy);
        }

        // 2. Ctrl+C while pending_approval modal is active BOTH denies reply AND sets abort_flag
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
        assert_eq!(rrx.recv().unwrap(), false);
        assert!(abort.load(Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(&ws);
    }
}
