//! TUI keyboard event handling, approval/question prompts, modals, and command dispatch.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::state::{
    doctor_dot_label, is_always_allow_approval_input, job_rows, next_char_boundary,
    prev_char_boundary, OverlayModal, TranscriptKind, TuiState, WorkerCmd,
};

fn current_line_bounds(text: &str, cursor_pos: usize) -> (usize, usize) {
    let pos = cursor_pos.min(text.len());
    let start = text[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let end = text[pos..].find('\n').map(|i| pos + i).unwrap_or(text.len());
    (start, end)
}

fn move_cursor_vertical(text: &str, cursor_pos: usize, up: bool) -> Option<usize> {
    let pos = cursor_pos.min(text.len());
    let mut ranges = Vec::new();
    let mut start = 0usize;
    for (idx, ch) in text.char_indices() {
        if ch == '\n' {
            ranges.push((start, idx));
            start = idx + 1;
        }
    }
    ranges.push((start, text.len()));

    let cur_idx = ranges
        .iter()
        .position(|&(s, e)| pos >= s && pos <= e)
        .unwrap_or(0);
    let target_idx = if up {
        if cur_idx == 0 {
            return None;
        }
        cur_idx - 1
    } else {
        if cur_idx + 1 >= ranges.len() {
            return None;
        }
        cur_idx + 1
    };

    let (cur_s, _) = ranges[cur_idx];
    let col_chars = text[cur_s..pos].chars().count();
    let (tgt_s, tgt_e) = ranges[target_idx];
    let mut new_pos = tgt_s;
    for (count, (off, _)) in text[tgt_s..tgt_e].char_indices().enumerate() {
        if count == col_chars {
            return Some(tgt_s + off);
        }
        new_pos = tgt_s + off;
    }
    if text[tgt_s..tgt_e].chars().count() <= col_chars {
        Some(tgt_e)
    } else {
        Some(new_pos)
    }
}

fn is_plain_char(key: KeyEvent) -> bool {
    !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}

impl TuiState {
    pub fn handle_paste(&mut self, raw: &str) {
        let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
        if normalized.is_empty() || self.pending_approval.is_some() {
            return;
        }
        if let Some(pq) = &mut self.pending_question {
            let single_line: String = normalized
                .chars()
                .map(|c| if c == '\n' { ' ' } else { c })
                .collect();
            let pos = pq.cursor.min(pq.answer.len());
            pq.answer.insert_str(pos, &single_line);
            pq.cursor = pos + single_line.len();
            return;
        }
        if let OverlayModal::ModelPicker { cursor, filter } = &mut self.modal {
            let single_line: String = normalized
                .chars()
                .filter(|c| *c != '\n' && *c != '\t')
                .collect();
            if !single_line.is_empty() {
                filter.push_str(&single_line);
                *cursor = 0;
            }
            return;
        }
        if self.modal != OverlayModal::None || self.expanded_tool.is_some() {
            return;
        }
        let pos = self.cursor_pos.min(self.input.len());
        self.input.insert_str(pos, &normalized);
        self.cursor_pos = pos + normalized.len();
        self.history_index = None;
        self.history_draft.clear();
        self.autocomplete_cursor = 0;
    }

    pub fn handle_key(
        &mut self,
        key: KeyEvent,
        cmd_tx: &mpsc::Sender<WorkerCmd>,
        abort_flag: &Arc<AtomicBool>,
    ) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('d'))
        {
            if let Some(pending) = self.pending_approval.take() {
                let _ = pending.reply.send(false);
            }
            if let Some(pq) = self.pending_question.take() {
                let _ = pq.reply.send(None);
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
                self.history_index = None;
                self.history_draft.clear();
                self.autocomplete_cursor = 0;
            }
            return;
        }

        if let Some(pending) = self.pending_approval.take() {
            let tool_name = pending.request.tool_name.clone();
            if is_always_allow_approval_input(key) && is_plain_char(key) {
                if !pending.request.allow_session_cache {
                    self.push_item(
                        TranscriptKind::System,
                        "Approved once (managed or scoped shell/path rule cannot be cached for session).",
                    );
                } else if !tool_name.is_empty() {
                    if matches!(key.code, KeyCode::Char('A')) {
                        match crate::allowlist::add_tool(&self.workspace, &tool_name) {
                            Ok(()) => {
                                self.persistent_allowed_tools.insert(tool_name.clone());
                                self.push_item(
                                    TranscriptKind::System,
                                    format!(
                                        "Persisted allow rule for '{tool_name}' in .champ/allowlist.json."
                                    ),
                                );
                            }
                            Err(e) => {
                                self.push_item(
                                    TranscriptKind::System,
                                    format!(
                                        "Approved once (failed to persist allow rule for '{tool_name}': {e})."
                                    ),
                                );
                            }
                        }
                    } else {
                        self.session_allowed_tools.insert(tool_name.clone());
                        let _ = cmd_tx.send(WorkerCmd::Slash(format!("/allow-session {tool_name}")));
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

        if let Some(mut pq) = self.pending_question.take() {
            match key.code {
                KeyCode::Esc => {
                    let q = pq.question.clone();
                    let _ = pq.reply.send(None);
                    self.push_item(TranscriptKind::System, format!("Dismissed prompt: {q}"));
                }
                KeyCode::Enter => {
                    let ans = pq.answer.trim().to_string();
                    let chosen = if ans.is_empty() {
                        pq.options.first().cloned()
                    } else {
                        Some(ans)
                    };
                    self.push_item(
                        TranscriptKind::System,
                        format!(
                            "Answered '{}': {}",
                            pq.question,
                            chosen.as_deref().unwrap_or("(skipped)")
                        ),
                    );
                    let _ = pq.reply.send(chosen);
                }
                KeyCode::Backspace => {
                    if pq.cursor > 0 && pq.cursor <= pq.answer.len() {
                        let prev = prev_char_boundary(&pq.answer, pq.cursor);
                        pq.answer.drain(prev..pq.cursor);
                        pq.cursor = prev;
                    }
                    self.pending_question = Some(pq);
                }
                KeyCode::Delete => {
                    if pq.cursor < pq.answer.len() {
                        let next = next_char_boundary(&pq.answer, pq.cursor);
                        pq.answer.drain(pq.cursor..next);
                    }
                    self.pending_question = Some(pq);
                }
                KeyCode::Left => {
                    pq.cursor = prev_char_boundary(&pq.answer, pq.cursor);
                    self.pending_question = Some(pq);
                }
                KeyCode::Right => {
                    pq.cursor = next_char_boundary(&pq.answer, pq.cursor);
                    self.pending_question = Some(pq);
                }
                KeyCode::Home => {
                    pq.cursor = 0;
                    self.pending_question = Some(pq);
                }
                KeyCode::End => {
                    pq.cursor = pq.answer.len();
                    self.pending_question = Some(pq);
                }
                KeyCode::Char(c) if is_plain_char(key) => {
                    let pos = pq.cursor.min(pq.answer.len());
                    pq.answer.insert(pos, c);
                    pq.cursor = pos + c.len_utf8();
                    self.pending_question = Some(pq);
                }
                _ => {
                    self.pending_question = Some(pq);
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
                self.expanded_tool = match self.expanded_tool {
                    None => Some(self.tool_records.len() - 1),
                    Some(0) => None,
                    Some(idx) => Some(idx - 1),
                };
            }
            return;
        }

        if let Some(idx) = self.expanded_tool {
            match key.code {
                KeyCode::Esc => {
                    self.expanded_tool = None;
                    return;
                }
                KeyCode::Left | KeyCode::Up => {
                    self.expanded_tool = Some(idx.saturating_sub(1));
                    return;
                }
                KeyCode::Right | KeyCode::Down => {
                    let last = self.tool_records.len().saturating_sub(1);
                    self.expanded_tool = Some((idx + 1).min(last));
                    return;
                }
                _ => {}
            }
        }

        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('p') | KeyCode::Char('P') => {
                    self.modal = OverlayModal::ModelPicker {
                        cursor: 0,
                        filter: String::new(),
                    };
                    return;
                }
                KeyCode::Char('g') | KeyCode::Char('G') => {
                    self.modal = OverlayModal::Details;
                    return;
                }
                KeyCode::Char('l') | KeyCode::Char('L') => {
                    if self.busy {
                        self.push_item(
                            TranscriptKind::System,
                            "Cannot clear while a turn is running — press Ctrl+C first.",
                        );
                    } else {
                        self.clear_conversation();
                        let _ = cmd_tx.send(WorkerCmd::Slash("/clear".into()));
                    }
                    return;
                }
                KeyCode::Up => {
                    self.scroll_from_bottom = self.scroll_from_bottom.saturating_add(1);
                    return;
                }
                KeyCode::Down => {
                    self.scroll_from_bottom = self.scroll_from_bottom.saturating_sub(1);
                    return;
                }
                _ => {}
            }
        }

        let ac_len = self.active_autocomplete().len();
        match key.code {
            KeyCode::F(1) => self.modal = OverlayModal::Onboarding,
            KeyCode::F(2) => {
                self.modal = OverlayModal::ModelPicker {
                    cursor: 0,
                    filter: String::new(),
                };
            }
            KeyCode::F(3) => self.modal = OverlayModal::Settings { cursor: 0 },
            KeyCode::F(4) => {
                self.modal = OverlayModal::Integrations;
                let _ = cmd_tx.send(WorkerCmd::SyncIntegrations);
            }
            KeyCode::F(5) => self.modal = OverlayModal::Plan,
            KeyCode::F(6) => {
                self.refresh_sessions();
                self.modal = OverlayModal::Sessions { cursor: 0 };
            }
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
                } else if let Some(new_pos) = move_cursor_vertical(&self.input, self.cursor_pos, true)
                {
                    self.cursor_pos = new_pos;
                    self.clamp_autocomplete_cursor();
                } else if !self.prompt_history.is_empty() {
                    let next_idx = match self.history_index {
                        None => {
                            self.history_draft = self.input.clone();
                            self.prompt_history.len() - 1
                        }
                        Some(0) => 0,
                        Some(i) => i - 1,
                    };
                    self.history_index = Some(next_idx);
                    self.input = self.prompt_history[next_idx].clone();
                    self.cursor_pos = self.input.len();
                    self.autocomplete_cursor = 0;
                }
            }
            KeyCode::Down => {
                if ac_len > 0 {
                    if self.autocomplete_cursor + 1 < ac_len {
                        self.autocomplete_cursor += 1;
                    }
                } else if let Some(new_pos) =
                    move_cursor_vertical(&self.input, self.cursor_pos, false)
                {
                    self.cursor_pos = new_pos;
                    self.clamp_autocomplete_cursor();
                } else if let Some(idx) = self.history_index {
                    if idx + 1 < self.prompt_history.len() {
                        let next_idx = idx + 1;
                        self.history_index = Some(next_idx);
                        self.input = self.prompt_history[next_idx].clone();
                    } else {
                        self.history_index = None;
                        self.input = std::mem::take(&mut self.history_draft);
                    }
                    self.cursor_pos = self.input.len();
                    self.autocomplete_cursor = 0;
                }
            }
            KeyCode::Enter if key.modifiers.intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) => {
                let pos = self.cursor_pos.min(self.input.len());
                self.input.insert(pos, '\n');
                self.cursor_pos = pos + 1;
                self.history_index = None;
                self.history_draft.clear();
                self.autocomplete_cursor = 0;
            }
            KeyCode::Enter => {
                let text = self.input.trim().to_string();
                if text.is_empty() {
                    return;
                }
                self.input.clear();
                self.cursor_pos = 0;
                self.history_index = None;
                self.history_draft.clear();
                self.autocomplete_cursor = 0;
                self.submit_text(&text, cmd_tx, abort_flag);
            }
            KeyCode::Backspace => {
                if self.cursor_pos > 0 && self.cursor_pos <= self.input.len() {
                    let prev = prev_char_boundary(&self.input, self.cursor_pos);
                    self.input.drain(prev..self.cursor_pos);
                    self.cursor_pos = prev;
                    self.history_index = None;
                    self.history_draft.clear();
                    self.autocomplete_cursor = 0;
                }
            }
            KeyCode::Delete => {
                if self.cursor_pos < self.input.len() {
                    let next = next_char_boundary(&self.input, self.cursor_pos);
                    self.input.drain(self.cursor_pos..next);
                    self.history_index = None;
                    self.history_draft.clear();
                    self.autocomplete_cursor = 0;
                }
            }
            KeyCode::Left => {
                self.cursor_pos = prev_char_boundary(&self.input, self.cursor_pos);
                self.clamp_autocomplete_cursor();
            }
            KeyCode::Right => {
                self.cursor_pos = next_char_boundary(&self.input, self.cursor_pos);
                self.clamp_autocomplete_cursor();
            }
            KeyCode::Home => {
                let (line_start, _) = current_line_bounds(&self.input, self.cursor_pos);
                self.cursor_pos = line_start;
                self.clamp_autocomplete_cursor();
            }
            KeyCode::End => {
                let (_, line_end) = current_line_bounds(&self.input, self.cursor_pos);
                self.cursor_pos = line_end;
                self.clamp_autocomplete_cursor();
            }
            KeyCode::Char(c) if is_plain_char(key) => {
                let pos = self.cursor_pos.min(self.input.len());
                self.input.insert(pos, c);
                self.cursor_pos = pos + c.len_utf8();
                self.history_index = None;
                self.history_draft.clear();
                self.autocomplete_cursor = 0;
            }
            _ => {}
        }
    }

    fn handle_modal_key(&mut self, key: KeyEvent, cmd_tx: &mpsc::Sender<WorkerCmd>) {
        if matches!(self.modal, OverlayModal::ModelPicker { .. }) {
            self.handle_model_picker_key(key, cmd_tx);
            return;
        }
        match key.code {
            KeyCode::Esc => {
                self.modal = OverlayModal::None;
            }
            KeyCode::Char('d') | KeyCode::Char('D') if is_plain_char(key) => {
                self.show_technical_details = !self.show_technical_details;
            }
            KeyCode::Up => match &mut self.modal {
                OverlayModal::Settings { cursor }
                | OverlayModal::Sessions { cursor }
                | OverlayModal::Jobs { cursor } => {
                    *cursor = cursor.saturating_sub(1);
                }
                _ => {}
            },
            KeyCode::Down => match &mut self.modal {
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
            KeyCode::Char('k') | KeyCode::Char('K') if is_plain_char(key) => {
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
            KeyCode::Char('x') | KeyCode::Char('X') if is_plain_char(key) => {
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
                    OverlayModal::Settings { cursor } => match cursor {
                        0..=2 => {
                            if self.busy {
                                self.push_item(
                                    TranscriptKind::System,
                                    "Cannot switch permission mode while a turn is active — press Ctrl+C to abort first.",
                                );
                                return;
                            }
                            let mode = match cursor {
                                0 => "read-only",
                                1 => "supervised",
                                _ => "autonomous",
                            };
                            self.session_always_approve = false;
                            self.session_allowed_tools.clear();
                            let _ = cmd_tx.send(WorkerCmd::Slash(format!("/mode {mode}")));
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
                        if self.busy {
                            self.push_item(
                                TranscriptKind::System,
                                "Cannot switch session while a turn is active — press Ctrl+C to abort first.",
                            );
                            return;
                        }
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

    fn handle_model_picker_key(&mut self, key: KeyEvent, cmd_tx: &mpsc::Sender<WorkerCmd>) {
        let OverlayModal::ModelPicker { cursor, filter } = &self.modal else {
            return;
        };
        let mut cur = *cursor;
        let mut next_filter = filter.clone();

        match key.code {
            KeyCode::Esc => {
                self.modal = OverlayModal::None;
            }
            KeyCode::Up => {
                cur = cur.saturating_sub(1);
                self.modal = OverlayModal::ModelPicker {
                    cursor: cur,
                    filter: next_filter,
                };
            }
            KeyCode::Down => {
                let n = self.filtered_model_infos(&next_filter).len();
                if cur + 1 < n {
                    cur += 1;
                }
                self.modal = OverlayModal::ModelPicker {
                    cursor: cur,
                    filter: next_filter,
                };
            }
            KeyCode::Backspace => {
                next_filter.pop();
                self.modal = OverlayModal::ModelPicker {
                    cursor: 0,
                    filter: next_filter,
                };
            }
            KeyCode::Char(c) if is_plain_char(key) => {
                next_filter.push(c);
                self.modal = OverlayModal::ModelPicker {
                    cursor: 0,
                    filter: next_filter,
                };
            }
            KeyCode::Enter => {
                let chosen = self
                    .filtered_model_infos(&next_filter)
                    .get(cur)
                    .map(|info| {
                        if !info.detail_id.is_empty() {
                            format!("{}/{}", info.detail_id, info.model)
                        } else if !info.provider.is_empty() {
                            format!("{}/{}", info.provider, info.model)
                        } else {
                            info.model.clone()
                        }
                    });
                self.modal = OverlayModal::None;
                if self.busy {
                    self.push_item(
                        TranscriptKind::System,
                        "Cannot switch model while a turn is active — press Ctrl+C to abort first.",
                    );
                    return;
                }
                if let Some(target) = chosen {
                    let _ = cmd_tx.send(WorkerCmd::Slash(format!("/model {target}")));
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
        let trimmed = text.trim();
        if !trimmed.is_empty()
            && trimmed != "/quit"
            && trimmed != "/exit"
            && self.prompt_history.last().map(|s| s.as_str()) != Some(trimmed)
        {
            self.prompt_history.push(trimmed.to_string());
        }
        if trimmed == "/quit" || trimmed == "/exit" {
            abort_flag.store(true, Ordering::SeqCst);
            self.should_quit = true;
            let _ = cmd_tx.send(WorkerCmd::Quit);
            return;
        }
        if trimmed == "/model" {
            self.modal = OverlayModal::ModelPicker {
                cursor: 0,
                filter: String::new(),
            };
            return;
        }
        if trimmed == "/settings" {
            self.modal = OverlayModal::Settings { cursor: 0 };
            return;
        }
        if trimmed == "/sessions" {
            self.refresh_sessions();
            self.modal = OverlayModal::Sessions { cursor: 0 };
            return;
        }
        if trimmed == "/integrations" {
            self.modal = OverlayModal::Integrations;
            let _ = cmd_tx.send(WorkerCmd::SyncIntegrations);
            return;
        }
        if trimmed == "/plan" {
            self.modal = OverlayModal::Plan;
            return;
        }
        if trimmed == "/details" {
            self.modal = OverlayModal::Details;
            return;
        }
        if trimmed == "/theme" {
            self.theme = self.theme.toggle();
            self.push_item(TranscriptKind::System, format!("Theme: {:?}", self.theme));
            return;
        }
        if trimmed == "/clear" {
            if self.busy {
                self.push_item(
                    TranscriptKind::System,
                    "Cannot clear while a turn is running — press Ctrl+C first.",
                );
                return;
            }
            self.clear_conversation();
            let _ = cmd_tx.send(WorkerCmd::Slash("/clear".into()));
            return;
        }
        if let Some(parsed_shell) = super::worker::parse_bang_shell_command(trimmed) {
            match parsed_shell {
                Err(usage) => {
                    self.push_item(TranscriptKind::System, usage);
                    return;
                }
                Ok(shell_cmd) => {
                    if self.busy {
                        self.push_item(
                            TranscriptKind::System,
                            "Cannot run shell command while a turn is active — press Ctrl+C to abort first.",
                        );
                        return;
                    }
                    self.push_item(TranscriptKind::User, trimmed.to_string());
                    self.busy = true;
                    self.streaming_buf.clear();
                    abort_flag.store(false, Ordering::SeqCst);
                    let _ = cmd_tx.send(WorkerCmd::Shell(shell_cmd.to_string()));
                    return;
                }
            }
        }
        if trimmed.starts_with('/') {
            let cmd_word = trimmed.split_whitespace().next().unwrap_or("");
            let is_builtin = matches!(
                cmd_word,
                "/help"
                    | "/allow-session"
                    | "/model"
                    | "/mode"
                    | "/settings"
                    | "/compact"
                    | "/session"
                    | "/sessions"
                    | "/rewind"
                    | "/plan"
                    | "/details"
                    | "/skill"
                    | "/skills"
                    | "/mcp"
                    | "/lsp"
                    | "/plugins"
                    | "/jobs"
                    | "/kill-job"
                    | "/clear"
                    | "/quit"
                    | "/exit"
            );
            let is_custom_skill = !is_builtin
                && self
                    .available_skills
                    .iter()
                    .any(|(name, _)| format!("/{}", name.trim_start_matches('/')) == cmd_word);
            let is_mutating = matches!(
                cmd_word,
                "/compact" | "/rewind" | "/session" | "/model" | "/mode" | "/skill" | "/allow-session"
            ) || is_custom_skill;
            if self.busy && is_mutating {
                self.push_item(
                    TranscriptKind::System,
                    format!(
                        "Cannot run {cmd_word} while a turn is active — press Ctrl+C to abort first."
                    ),
                );
                return;
            }
            if cmd_word == "/mode" {
                self.session_always_approve = false;
                self.session_allowed_tools.clear();
            }
            let _ = cmd_tx.send(WorkerCmd::Slash(trimmed.to_string()));
            return;
        }
        if self.busy {
            self.push_item(
                TranscriptKind::System,
                "Agent is currently busy — press Ctrl+C to abort first.",
            );
            return;
        }
        self.push_item(TranscriptKind::User, trimmed.to_string());
        self.busy = true;
        self.streaming_buf.clear();
        abort_flag.store(false, Ordering::SeqCst);
        let _ = cmd_tx.send(WorkerCmd::Prompt(trimmed.to_string()));
    }
}
