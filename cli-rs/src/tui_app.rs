//! Native Ratatui interactive TUI and line REPL replacing the Node/Ink UI.

use std::io::{self, BufRead, Write};
use std::path::Path;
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
use crate::agent::{self, AgentRuntimeContext, TurnHooks};
use crate::args::{Flags, Mode};

pub fn rust_tui_enabled() -> bool {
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
}

pub enum WorkerEvent {
    Delta(String),
    ToolStart { name: String, summary: String },
    ToolResult { name: String, ok: bool, summary: String },
    ApprovalRequest { description: String, reply: mpsc::Sender<bool> },
    TurnFinished {
        ok: bool,
        message: String,
        provider: String,
        model: String,
        context_window: usize,
        tokens_est: usize,
        mode_label: String,
    },
    Info(String),
}

pub enum WorkerCmd {
    Prompt(String),
    Slash(String),
    Quit,
}

pub struct TuiState {
    pub workspace_label: String,
    pub model_label: String,
    pub provider_label: String,
    pub mode_label: String,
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
    pub busy: bool,
    pub tick: usize,
    pub modal: OverlayModal,
    pub pending_approval: Option<(String, mpsc::Sender<bool>)>,
    pub session_always_approve: bool,
    pub should_quit: bool,
    pub available_models: Vec<String>,
    pub available_sessions: Vec<String>,
}

impl TuiState {
    pub fn new(workspace: &Path, ctx: &AgentRuntimeContext, theme: TuiTheme) -> Self {
        let mut models: Vec<String> = list_configured_models()
            .into_iter()
            .map(|m| format!("{}/{}", m.provider, m.model))
            .collect();
        let current_full = format!("{}/{}", ctx.endpoint.kind.as_str(), ctx.endpoint.model);
        if !models.contains(&current_full) {
            models.insert(0, current_full);
        }
        let sessions = crate::session::list_sessions(workspace)
            .unwrap_or_default()
            .into_iter()
            .map(|s| s.id)
            .collect();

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

        Self {
            workspace_label: workspace
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("workspace")
                .to_string(),
            model_label: ctx.endpoint.model.clone(),
            provider_label: ctx.endpoint.kind.as_str().to_string(),
            mode_label,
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
                text: "Champ native Rust TUI ready. Type a task, or /help, /model, /settings, /mcp, /sessions, /compact, /quit.".into(),
            }],
            streaming_buf: String::new(),
            busy: false,
            tick: 0,
            modal: OverlayModal::None,
            pending_approval: None,
            session_always_approve: false,
            should_quit: false,
            available_models: models,
            available_sessions: sessions,
        }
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
            WorkerEvent::ToolStart { name, summary } => {
                if !self.streaming_buf.is_empty() {
                    let buf = std::mem::take(&mut self.streaming_buf);
                    self.push_item(TranscriptKind::Assistant, buf);
                }
                self.push_item(TranscriptKind::Tool, format!("▶ {name} {summary}"));
            }
            WorkerEvent::ToolResult { name, ok, summary } => {
                let mark = if ok { "✓" } else { "✗" };
                let snippet: String = summary.lines().take(3).collect::<Vec<_>>().join(" | ");
                self.push_item(
                    if ok {
                        TranscriptKind::Tool
                    } else {
                        TranscriptKind::Error
                    },
                    format!("{mark} {name}: {snippet}"),
                );
            }
            WorkerEvent::ApprovalRequest { description, reply } => {
                if self.session_always_approve {
                    let _ = reply.send(true);
                } else {
                    self.pending_approval = Some((description, reply));
                }
            }
            WorkerEvent::TurnFinished {
                ok,
                message,
                provider,
                model,
                context_window,
                tokens_est,
                mode_label,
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
                self.busy = false;
                self.provider_label = provider;
                self.model_label = model;
                self.context_window = context_window;
                self.tokens_est = tokens_est;
                self.mode_label = mode_label;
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
        if let Some((_, reply)) = self.pending_approval.take() {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    let _ = reply.send(true);
                    self.push_item(TranscriptKind::System, "Approved tool call.");
                }
                KeyCode::Char('a') | KeyCode::Char('A') => {
                    self.session_always_approve = true;
                    let _ = reply.send(true);
                    self.push_item(
                        TranscriptKind::System,
                        "Approved tool call (auto-approving rest of session).",
                    );
                }
                _ => {
                    let _ = reply.send(false);
                    self.push_item(TranscriptKind::System, "Denied tool call.");
                }
            }
            return;
        }

        if self.modal != OverlayModal::None {
            self.handle_modal_key(key, cmd_tx);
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
                KeyCode::Char('l') => {
                    self.transcript.clear();
                    return;
                }
                _ => {}
            }
        }

        match key.code {
            KeyCode::F(2) => self.modal = OverlayModal::ModelPicker { cursor: 0 },
            KeyCode::F(3) => self.modal = OverlayModal::Settings { cursor: 0 },
            KeyCode::F(4) => self.modal = OverlayModal::Integrations,
            KeyCode::PageUp => {
                self.scroll_from_bottom = self.scroll_from_bottom.saturating_add(6);
            }
            KeyCode::PageDown => {
                self.scroll_from_bottom = self.scroll_from_bottom.saturating_sub(6);
            }
            KeyCode::Up => {
                self.scroll_from_bottom = self.scroll_from_bottom.saturating_add(1);
            }
            KeyCode::Down => {
                self.scroll_from_bottom = self.scroll_from_bottom.saturating_sub(1);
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
            KeyCode::Up => match &mut self.modal {
                OverlayModal::ModelPicker { cursor }
                | OverlayModal::Settings { cursor }
                | OverlayModal::Sessions { cursor } => {
                    *cursor = cursor.saturating_sub(1);
                }
                OverlayModal::Integrations | OverlayModal::None => {}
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
                OverlayModal::Integrations | OverlayModal::None => {}
            },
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
                        if let Some(sid) = self.available_sessions.get(cursor).cloned() {
                            let _ = cmd_tx.send(WorkerCmd::Slash(format!("/session {sid}")));
                        }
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

fn draw_ui(f: &mut Frame, state: &TuiState) {
    let t = state.theme;
    let area = f.area();
    let root_bg = Block::default().style(Style::default().bg(t.bg()).fg(t.fg()));
    f.render_widget(root_bg, area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(6),
            Constraint::Length(1),
            Constraint::Length(3),
        ])
        .split(area);

    let ctx_pct = if state.context_window > 0 {
        ((state.tokens_est * 100) / state.context_window).min(100)
    } else {
        0
    };
    let header_line = Line::from(vec![
        Span::styled(
            " CHAMP ",
            Style::default()
                .fg(Color::Black)
                .bg(t.accent())
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            format!("{} ", state.workspace_label),
            Style::default().fg(t.fg()).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("| {}/{} ", state.provider_label, state.model_label),
            Style::default().fg(t.accent()),
        ),
        Span::styled(
            format!("| mode:{} ", state.mode_label),
            Style::default().fg(t.warn()),
        ),
        Span::styled(
            format!("| ctx:{}% ({}/{}) ", ctx_pct, state.tokens_est, state.context_window),
            Style::default().fg(t.muted()),
        ),
        Span::styled(
            format!("| mcp:{}", state.mcp_summary),
            Style::default().fg(t.muted()),
        ),
    ]);
    let header = Paragraph::new(header_line).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(t.muted())),
    );
    f.render_widget(header, chunks[0]);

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

    let inner_h = chunks[1].height.saturating_sub(2) as usize;
    let total_lines = lines.len();
    let max_scroll = total_lines.saturating_sub(inner_h) as u16;
    let scroll_top = max_scroll.saturating_sub(state.scroll_from_bottom.min(max_scroll));
    let transcript = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll((scroll_top, 0))
        .block(
            Block::default()
                .title(" Transcript (PgUp/PgDn scroll) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(t.muted())),
        );
    f.render_widget(transcript, chunks[1]);

    // Status bar
    let spinner = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];
    let status_text = if state.busy {
        format!(
            " {} Running… (Ctrl+C to abort) | F2 Models  F3 Settings  F4 MCP/LSP",
            spinner[state.tick % spinner.len()]
        )
    } else {
        " Ready | F2 Models  F3 Settings  F4 MCP/LSP  /help  /compact  /sessions  /quit".into()
    };
    f.render_widget(
        Paragraph::new(status_text).style(Style::default().fg(t.muted())),
        chunks[2],
    );

    // Input box
    let input = Paragraph::new(state.input.as_str()).block(
        Block::default()
            .title(" Prompt ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(t.accent())),
    );
    f.render_widget(input, chunks[3]);
    f.set_cursor_position((
        chunks[3].x + 1 + state.input[..state.cursor_pos].chars().count() as u16,
        chunks[3].y + 1,
    ));

    // Modals
    if let Some((desc, _)) = &state.pending_approval {
        let popup = centered_rect(70, 35, area);
        f.render_widget(Clear, popup);
        let modal = Paragraph::new(format!(
            "Tool requires approval:\n\n{desc}\n\n[y] Allow once   [a] Always allow this session   [n/Esc] Deny"
        ))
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

    match &state.modal {
        OverlayModal::None => {}
        OverlayModal::ModelPicker { cursor } => {
            let popup = centered_rect(65, 55, area);
            f.render_widget(Clear, popup);
            let items: Vec<ListItem> = state
                .available_models
                .iter()
                .enumerate()
                .map(|(i, m)| {
                    let prefix = if i == *cursor { "▶ " } else { "  " };
                    ListItem::new(format!("{prefix}{m}"))
                })
                .collect();
            let list = List::new(items).block(
                Block::default()
                    .title(" Select Model (Enter=Switch, Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
            f.render_widget(list, popup);
        }
        OverlayModal::Settings { cursor } => {
            let popup = centered_rect(60, 45, area);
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
            let popup = centered_rect(65, 55, area);
            f.render_widget(Clear, popup);
            let items: Vec<ListItem> = if state.available_sessions.is_empty() {
                vec![ListItem::new("  (no saved sessions in .champ/sessions)")]
            } else {
                state
                    .available_sessions
                    .iter()
                    .enumerate()
                    .map(|(i, s)| {
                        let prefix = if i == *cursor { "▶ " } else { "  " };
                        ListItem::new(format!("{prefix}{s}"))
                    })
                    .collect()
            };
            let list = List::new(items).block(
                Block::default()
                    .title(" Sessions (Enter=Resume, Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
            f.render_widget(list, popup);
        }
        OverlayModal::Integrations => {
            let popup = centered_rect(70, 50, area);
            f.render_widget(Clear, popup);
            let info = format!(
                "MCP Servers: {}\nLSP Servers: {}\nWorkspace: {}\n\nPress Esc to close.",
                state.mcp_summary, state.lsp_summary, state.workspace_label
            );
            let p = Paragraph::new(info).wrap(Wrap { trim: false }).block(
                Block::default()
                    .title(" Integrations (MCP / LSP) ")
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
                    .map(|j| format!("{} [{}] {}", j.id, j.status, j.command))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        "/clear" => {
            ctx.reset_conversation();
            "Cleared conversation history.".into()
        }
        other => format!("Unknown command: {other} (try /help)"),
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
                        on_tool_start: Some(Box::new({
                            let tx = ev_tx.clone();
                            move |_, name, args| {
                                let _ = tx.send(WorkerEvent::ToolStart {
                                    name: name.to_string(),
                                    summary: args.to_string(),
                                });
                            }
                        })),
                        on_tool_result: Some(Box::new({
                            let tx = ev_tx.clone();
                            move |_, name, ok, out| {
                                let _ = tx.send(WorkerEvent::ToolResult {
                                    name: name.to_string(),
                                    ok,
                                    summary: out.to_string(),
                                });
                            }
                        })),
                        approve: Some(Box::new({
                            let tx = ev_tx.clone();
                            move |desc| {
                                let (rtx, rrx) = mpsc::channel();
                                let _ = tx.send(WorkerEvent::ApprovalRequest {
                                    description: desc.to_string(),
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
        });
        assert!(!st.busy);
        assert_eq!(st.model_label, "qwen2.5");
        let _ = std::fs::remove_dir_all(&ws);
    }
}
