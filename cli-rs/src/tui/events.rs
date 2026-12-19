//! TUI keyboard event handling, approval/question prompts, modals, and command dispatch.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::state::{
    doctor_dot_label, is_always_allow_approval_input, job_rows, next_char_boundary,
    prev_char_boundary, OverlayModal, TranscriptKind, TuiState, WorkerCmd,
};

impl TuiState {
    pub fn handle_key(
        &mut self,
        key: KeyEvent,
        cmd_tx: &mpsc::Sender<WorkerCmd>,
        abort_flag: &Arc<AtomicBool>,
    ) {
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('d'))
        {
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
                if !pending.request.allow_session_cache {
                    self.push_item(
                        TranscriptKind::System,
                        "Approved once (managed or scoped shell/path rule cannot be cached for session).",
                    );
                } else if !tool_name.is_empty() {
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

        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('e') | KeyCode::Char('E'))
        {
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
                KeyCode::Char('p') => {
                    self.modal = OverlayModal::ModelPicker { cursor: 0 };
                    return;
                }
                KeyCode::Char('g') | KeyCode::Char('G') => {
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
                _ => {}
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
                _ => {}
            },
            KeyCode::Char('k') | KeyCode::Char('K') => {
                if let OverlayModal::Sessions { cursor } = &mut self.modal {
                    if let Some(row) = self.available_sessions.get(*cursor).cloned() {
                        match crate::session::delete_session(&self.workspace, &row.id) {
                            Ok(()) => {
                                self.available_sessions.retain(|s| s.id != row.id);
                                if self.available_sessions.is_empty() {
                                    *cursor = 0;
                                } else {
                                    *cursor = (*cursor).min(self.available_sessions.len() - 1);
                                }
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
                            self.session_always_approve = false;
                            self.session_allowed_tools.clear();
                            let _ = cmd_tx.send(WorkerCmd::Slash("/mode read-only".into()));
                        }
                        1 => {
                            self.session_always_approve = false;
                            self.session_allowed_tools.clear();
                            let _ = cmd_tx.send(WorkerCmd::Slash("/mode supervised".into()));
                        }
                        2 => {
                            self.session_always_approve = false;
                            self.session_allowed_tools.clear();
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
            self.tool_records.clear();
            self.tool_id_map.clear();
            self.pending_tool_paths.clear();
            self.expanded_tool = None;
            self.plan_items.clear();
            self.changed_files.clear();
            let _ = cmd_tx.send(WorkerCmd::Slash("/clear".into()));
            return;
        }
        if text.starts_with("/mode") {
            self.session_always_approve = false;
            self.session_allowed_tools.clear();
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
