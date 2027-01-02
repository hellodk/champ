//! TUI keyboard event handling, approval/question prompts, modals, and command dispatch.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Instant;

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;

use super::state::{
    clamp_to_grapheme_boundary, doctor_dot_label, is_always_allow_approval_input, job_rows,
    next_grapheme_boundary, next_word_boundary, prev_grapheme_boundary, prev_word_boundary,
    ActiveInspector, EndpointModalMode, ModelPickerRow, OnboardingStep, OverlayModal, SessionRow,
    TextSelection, TranscriptKind, TuiState, TuiTheme, WorkerCmd, DOUBLE_ESC_EXIT_WINDOW,
};

const DOUBLE_ESC_TOAST_TICKS: u16 = 25;

/// Compose or edit prompt text in an external `$VISUAL` / `$EDITOR` (or explicit `editor_override`).
pub fn compose_in_external_editor_with(
    initial: &str,
    editor_override: Option<&str>,
) -> Result<String, String> {
    let editor = editor_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            std::env::var("VISUAL")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            std::env::var("EDITOR")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| {
            if cfg!(windows) {
                "notepad".to_string()
            } else {
                "vi".to_string()
            }
        });

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = std::env::temp_dir().join(format!(
        "champ-compose-{}-{nanos}.md",
        std::process::id()
    ));
    std::fs::write(&tmp_path, initial)
        .map_err(|e| format!("failed to write temporary compose buffer: {e}"))?;

    let mut parts = editor.split_whitespace();
    let Some(program) = parts.next() else {
        let _ = std::fs::remove_file(&tmp_path);
        return Err("external editor command is empty".into());
    };
    let args: Vec<&str> = parts.collect();
    let status = std::process::Command::new(program)
        .args(&args)
        .arg(&tmp_path)
        .status()
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            format!("failed to launch external editor '{program}': {e}")
        })?;
    let edited = std::fs::read_to_string(&tmp_path)
        .map_err(|e| format!("failed to read external editor output: {e}"));
    let _ = std::fs::remove_file(&tmp_path);
    if !status.success() {
        return Err(format!("external editor '{program}' exited with {status}"));
    }
    edited
}

/// Launch `$VISUAL` / `$EDITOR` to compose prompt text.
pub fn compose_in_external_editor(initial: &str) -> Result<String, String> {
    compose_in_external_editor_with(initial, None)
}

enum SessionDeleteConfirmation {
    Confirmed(Result<(), String>),
    Cancelled,
    Pending,
}

fn resolve_session_delete_confirmation(
    workspace: &std::path::Path,
    row: &SessionRow,
    code: KeyCode,
) -> SessionDeleteConfirmation {
    match code {
        KeyCode::Enter => SessionDeleteConfirmation::Confirmed(
            crate::session::delete_session_from_path(workspace, &row.id, &row.path),
        ),
        KeyCode::Esc => SessionDeleteConfirmation::Cancelled,
        _ => SessionDeleteConfirmation::Pending,
    }
}

pub const ACTION_PALETTE_ITEMS: &[(&str, &str)] = &[
    ("model", "Switch Model (/model)"),
    ("models", "Manage Models (add, search, verify, edit caps)"),
    ("endpoints", "Manage Endpoints (/endpoints)"),
    ("onboard", "Onboard New Endpoint (/onboard)"),
    ("mode", "Cycle Mode (Shift+Tab)"),
    ("rail", "Toggle Context Rail (^B)"),
    ("jobs", "Inspect Jobs (^J)"),
    ("diffs", "Inspect Diffs"),
    ("plan", "Inspect Plan"),
    ("mcp", "Inspect MCP"),
    ("lsp", "Inspect LSP & Diagnostics"),
    ("logs", "Diagnostic Logs (/logs)"),
    ("audit", "Audit Log (/audit)"),
    ("policy", "Tool Policy (/policy)"),
    ("routing", "Routing Explain (/routing)"),
    ("settings", "Settings (/settings)"),
    ("doctor", "Run /doctor"),
    ("theme", "Theme Picker (^T)"),
    ("sessions", "Sessions (/sessions)"),
    ("help", "Shortcuts Help (/help)"),
];

pub fn filtered_palette_actions(filter: &str) -> Vec<(&'static str, &'static str)> {
    let q = filter.trim().to_ascii_lowercase();
    ACTION_PALETTE_ITEMS
        .iter()
        .copied()
        .filter(|(id, label)| {
            q.is_empty()
                || label.to_ascii_lowercase().contains(&q)
                || id.to_ascii_lowercase().contains(&q)
        })
        .collect()
}

fn rect_contains(rect: Option<Rect>, col: u16, row: u16) -> bool {
    rect.is_some_and(|r| col >= r.x && col < r.right() && row >= r.y && row < r.bottom())
}

fn current_line_bounds(text: &str, cursor_pos: usize) -> (usize, usize) {
    let pos = cursor_pos.min(text.len());
    let start = text[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let end = text[pos..]
        .find('\n')
        .map(|i| pos + i)
        .unwrap_or(text.len());
    (start, end)
}

fn move_cursor_visual_vertical(
    text: &str,
    cursor_pos: usize,
    width: usize,
    up: bool,
) -> Option<usize> {
    let rows = super::state::wrap_input_rows(text, width);
    let (cur_row, cur_col) = super::state::cursor_visual_pos(&rows, text, cursor_pos);
    let target_row = if up {
        if cur_row == 0 {
            return None;
        }
        cur_row - 1
    } else {
        if cur_row + 1 >= rows.len() {
            return None;
        }
        cur_row + 1
    };
    Some(super::state::byte_index_at_visual_col(
        &rows[target_row],
        text,
        cur_col,
    ))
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
    !key.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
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
        if let OverlayModal::ActionPalette { cursor, filter } = &mut self.modal {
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
        if let OverlayModal::Onboarding(ref mut ob) = self.modal {
            match ob.step {
                OnboardingStep::EnterUrl => ob.paste_url(&normalized),
                OnboardingStep::EnterAuth { .. } => ob.paste_auth(&normalized),
                _ => {}
            }
            return;
        }
        if let OverlayModal::Endpoints(ref mut mode) = self.modal {
            match mode.as_mut() {
                EndpointModalMode::Edit {
                    field,
                    name,
                    base_url,
                    credential,
                    error,
                    ..
                } => {
                    *error = None;
                    match *field {
                        0 => name.insert_paste(&normalized),
                        1 => base_url.insert_paste(&normalized),
                        3 => credential.insert_paste(&normalized),
                        _ => {}
                    }
                }
                EndpointModalMode::Models {
                    cursor,
                    edit_mode,
                    filter,
                    searching,
                    notice,
                    error,
                    ..
                } => {
                    *error = None;
                    *notice = None;
                    if *searching {
                        let single_line: String = normalized
                            .chars()
                            .filter(|c| *c != '\n' && *c != '\r' && *c != '\t')
                            .collect();
                        filter.push_str(&single_line);
                        *cursor = 0;
                        return;
                    }
                    match edit_mode {
                        super::state::EndpointModelEditMode::Add { input }
                        | super::state::EndpointModelEditMode::Rename { input, .. }
                        | super::state::EndpointModelEditMode::EditCaps { input, .. }
                        | super::state::EndpointModelEditMode::EditContextWindow {
                            input, ..
                        } => {
                            input.insert_paste(&normalized);
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
            return;
        }
        if self.modal != OverlayModal::None || self.expanded_tool.is_some() {
            return;
        }
        self.push_composer_undo_snapshot();
        let insert_text = if let Some(img_path) =
            crate::multimodal::detect_pasted_image_path(&normalized, &self.workspace)
        {
            let name = std::path::Path::new(&img_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&img_path);
            self.toasts.push(
                super::components::toast::ToastLevel::Info,
                format!("Attached image: {name}"),
                36,
            );
            format!("@{img_path} ")
        } else {
            normalized
        };
        let pos = clamp_to_grapheme_boundary(&self.input, self.cursor_pos);
        self.input.insert_str(pos, &insert_text);
        self.cursor_pos = pos + insert_text.len();
        self.history_index = None;
        self.history_draft.clear();
        self.autocomplete_cursor = 0;
    }

    pub fn open_doctor_modal(&mut self) {
        self.modal_scroll = 0;
        if let Some(tx) = self.worker_tx.clone() {
            self.doctor_report = "Running Champ Doctor against active endpoint…".into();
            self.modal = OverlayModal::Doctor;
            let _ = tx.send(WorkerCmd::RunDoctor);
            return;
        }
        let (_, report) = doctor_dot_label(&self.workspace);
        let ((code, full, _), llm_ok, latency_ms) =
            crate::doctor_cmd::run_doctor_for_endpoint(&self.workspace, None);
        self.doctor_report = if code == 0 {
            self.attention_reason = None;
            full
        } else {
            format!("{report}\n{full}")
        };
        if llm_ok {
            self.doctor_dot = "ok".into();
            self.health_latency_ms = latency_ms;
        } else {
            self.doctor_dot = "down".into();
            self.health_latency_ms = None;
        }
        self.modal = OverlayModal::Doctor;
    }

    pub fn toggle_context_rail(&mut self) {
        if self.last_term_width < 100 {
            self.rail_overlay_open = !self.rail_overlay_open;
        } else {
            let auto_show = self.should_show_context_rail(self.last_term_width);
            let next = !self.rail_pinned_override.unwrap_or(auto_show);
            self.rail_pinned_override = Some(next);
        }
    }

    pub fn cycle_permission_mode(&mut self, cmd_tx: &mpsc::Sender<WorkerCmd>) {
        if let Some(reason) = self.mode_locked_reason.as_deref() {
            self.push_item(
                TranscriptKind::System,
                format!(
                    "Mode locked by {reason}: {}.",
                    self.effective_permission_profile
                ),
            );
            return;
        }
        if self.busy {
            self.push_item(
                TranscriptKind::System,
                "Cannot switch permission mode while a turn is active — press Ctrl+C to abort first.",
            );
            return;
        }
        let next = self.cycle_mode_labels();
        self.mode_label = next.clone();
        self.effective_permission_profile = next.clone();
        self.session_always_approve = false;
        self.session_allowed_tools.clear();
        let (read_only, auto_approve) = match next.as_str() {
            "read-only" => (true, false),
            "autonomous" => (false, true),
            _ => (false, false),
        };
        let _ = cmd_tx.send(WorkerCmd::SetMode {
            read_only,
            auto_approve,
        });
    }

    pub fn toggle_sandbox_mode(&mut self) {
        let next = match crate::agent::jobs::os_isolation_mode() {
            crate::agent::jobs::OsIsolationMode::Disabled => {
                crate::agent::jobs::OsIsolationMode::Required
            }
            crate::agent::jobs::OsIsolationMode::Required => {
                crate::agent::jobs::OsIsolationMode::Disabled
            }
            crate::agent::jobs::OsIsolationMode::Auto => {
                let (active, _) = crate::agent::jobs::sandbox_status();
                if active {
                    crate::agent::jobs::OsIsolationMode::Disabled
                } else {
                    crate::agent::jobs::OsIsolationMode::Required
                }
            }
        };
        crate::agent::jobs::set_os_isolation_override(Some(next));
        let (active, label) = crate::agent::jobs::sandbox_status();
        let badge = if active { "sandboxed" } else { "unconfined" };
        let msg = if next == crate::agent::jobs::OsIsolationMode::Required && !active {
            format!("Shell remains {badge} — {label}")
        } else {
            format!("Shell mode set to {badge} — {label}")
        };
        self.push_item(TranscriptKind::System, msg);
    }

    pub fn toggle_mouse_capture(&mut self) {
        self.set_mouse_capture(!self.mouse_capture_enabled);
    }

    pub fn set_mouse_capture(&mut self, enabled: bool) {
        self.mouse_capture_enabled = enabled;
        self.push_item(
            TranscriptKind::System,
            if enabled {
                "Mouse capture ON (click/scroll active; Alt+M or /mouse off for native text selection)."
            } else {
                "Mouse capture OFF (native terminal text selection enabled; Alt+M or /mouse on to re-enable)."
            },
        );
    }

    fn scroll_active_modal(&mut self, delta: isize) -> bool {
        let step_cursor = |cursor: &mut usize, max_len: usize| {
            if max_len == 0 {
                *cursor = 0;
            } else if delta < 0 {
                *cursor = cursor.saturating_sub(1);
            } else if *cursor + 1 < max_len {
                *cursor += 1;
            }
        };
        let model_len = match &self.modal {
            OverlayModal::ModelPicker { filter, .. } => self.model_picker_selectable_count(filter),
            _ => 0,
        };
        let palette_len = match &self.modal {
            OverlayModal::ActionPalette { filter, .. } => filtered_palette_actions(filter).len(),
            _ => 0,
        };
        let sessions_len = self.available_sessions.len();
        let endpoints_len = self.available_endpoints.len();
        let jobs_len = match &self.modal {
            OverlayModal::Jobs { .. } => job_rows(&self.workspace).len(),
            _ => 0,
        };
        match &mut self.modal {
            OverlayModal::None => {
                if self.show_keybindings {
                    if delta < 0 {
                        self.modal_scroll = self.modal_scroll.saturating_sub(3);
                    } else {
                        self.modal_scroll = self.modal_scroll.saturating_add(3);
                    }
                    true
                } else {
                    false
                }
            }
            OverlayModal::ModelPicker { cursor, .. } => {
                step_cursor(cursor, model_len);
                true
            }
            OverlayModal::Onboarding(ob) => {
                if let OnboardingStep::SelectModel { models, cursor, .. } = &mut ob.step {
                    step_cursor(cursor, models.len());
                }
                true
            }
            OverlayModal::Sessions { cursor } => {
                step_cursor(cursor, sessions_len);
                true
            }
            OverlayModal::Settings { cursor } => {
                step_cursor(cursor, 5);
                true
            }
            OverlayModal::ThemePicker { cursor, .. } => {
                step_cursor(cursor, TuiTheme::ALL.len());
                self.theme = TuiTheme::ALL[*cursor];
                true
            }
            OverlayModal::ActionPalette { cursor, .. } => {
                step_cursor(cursor, palette_len);
                true
            }
            OverlayModal::Jobs { cursor } => {
                step_cursor(cursor, jobs_len);
                true
            }
            OverlayModal::Endpoints(mode) => {
                if let EndpointModalMode::List { cursor } = mode.as_mut() {
                    step_cursor(cursor, endpoints_len);
                }
                true
            }
            OverlayModal::Logs => {
                if delta < 0 {
                    self.logs_scroll = self.logs_scroll.saturating_sub(3);
                } else {
                    self.logs_scroll = self.logs_scroll.saturating_add(3);
                }
                true
            }
            OverlayModal::Doctor
            | OverlayModal::Details
            | OverlayModal::Plan
            | OverlayModal::Integrations
            | OverlayModal::Audit
            | OverlayModal::Policy
            | OverlayModal::RoutingExplain
            | OverlayModal::KeybindingsHelp => {
                if delta < 0 {
                    self.modal_scroll = self.modal_scroll.saturating_sub(3);
                } else {
                    self.modal_scroll = self.modal_scroll.saturating_add(3);
                }
                true
            }
            OverlayModal::ConfirmSessionDelete { .. }
            | OverlayModal::ConfirmPruneStaleSessions { .. } => true,
        }
    }

    fn handle_modal_list_hover(&mut self, c: u16, r: u16) {
        let Some((_, idx)) = self
            .click_regions
            .modal_list_rows
            .iter()
            .find(|(rect, _)| rect_contains(Some(*rect), c, r))
            .copied()
        else {
            return;
        };
        match &mut self.modal {
            OverlayModal::ModelPicker { cursor, .. } => *cursor = idx,
            OverlayModal::Onboarding(ob) => {
                if let OnboardingStep::SelectModel { cursor, .. } = &mut ob.step {
                    *cursor = idx;
                }
            }
            OverlayModal::Sessions { cursor } => *cursor = idx,
            OverlayModal::Settings { cursor } => *cursor = idx,
            OverlayModal::ThemePicker { cursor, .. } => {
                let n = TuiTheme::ALL.len();
                let next = idx.min(n.saturating_sub(1));
                *cursor = next;
                self.theme = TuiTheme::ALL[next];
            }
            OverlayModal::ActionPalette { cursor, .. } => *cursor = idx,
            OverlayModal::Jobs { cursor } => *cursor = idx,
            OverlayModal::Endpoints(mode) => {
                if let EndpointModalMode::List { cursor } = mode.as_mut() {
                    *cursor = idx;
                }
            }
            _ => {}
        }
    }

    fn handle_modal_list_click(&mut self, c: u16, r: u16, cmd_tx: &mpsc::Sender<WorkerCmd>) {
        let Some((_, idx)) = self
            .click_regions
            .modal_list_rows
            .iter()
            .find(|(rect, _)| rect_contains(Some(*rect), c, r))
            .copied()
        else {
            return;
        };
        match &mut self.modal {
            OverlayModal::ModelPicker { cursor, .. } => {
                *cursor = idx;
                self.handle_model_picker_key(
                    KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                    cmd_tx,
                );
            }
            OverlayModal::Onboarding(ob) => {
                if let OnboardingStep::SelectModel { cursor, .. } = &mut ob.step {
                    *cursor = idx;
                    self.handle_onboarding_key(
                        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                        cmd_tx,
                    );
                }
            }
            OverlayModal::Sessions { cursor } => {
                *cursor = idx;
                self.handle_modal_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), cmd_tx);
            }
            OverlayModal::Settings { cursor } => {
                *cursor = idx;
                self.handle_modal_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), cmd_tx);
            }
            OverlayModal::ActionPalette { cursor, .. } => {
                *cursor = idx;
                self.handle_action_palette_key(
                    KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                    cmd_tx,
                );
            }
            OverlayModal::ThemePicker { cursor, .. } => {
                let n = TuiTheme::ALL.len();
                let next = idx.min(n.saturating_sub(1));
                *cursor = next;
                self.theme = TuiTheme::ALL[next];
                self.handle_theme_picker_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
            }
            OverlayModal::Jobs { cursor } => {
                *cursor = idx;
            }
            OverlayModal::Endpoints(mode) => {
                if let EndpointModalMode::List { cursor } = mode.as_mut() {
                    *cursor = idx;
                    self.handle_endpoints_key(
                        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                        cmd_tx,
                    );
                }
            }
            _ => {}
        }
    }

    fn modal_dismissible_on_outside_click(&self) -> bool {
        match &self.modal {
            OverlayModal::None => false,
            OverlayModal::Onboarding(ob) => !matches!(ob.step, OnboardingStep::Saving),
            OverlayModal::Endpoints(mode) => {
                !matches!(mode.as_ref(), EndpointModalMode::ConfirmDelete { .. })
            }
            _ => true,
        }
    }

    fn set_expanded_tool(&mut self, idx: Option<usize>) {
        self.expanded_tool = idx;
        if let Some(idx) = idx {
            if let Some(rec) = self.tool_records.get_mut(idx) {
                rec.load_spill(&self.workspace);
            }
        }
    }

    fn handle_left_click(
        &mut self,
        c: u16,
        r: u16,
        cmd_tx: &mpsc::Sender<WorkerCmd>,
        abort_flag: &Arc<AtomicBool>,
    ) {
        if self.pending_approval.is_some() || self.pending_question.is_some() {
            return;
        }
        if self.modal != OverlayModal::None || self.show_keybindings {
            if let Some(modal_rect) = self.click_regions.modal_rect {
                if !rect_contains(Some(modal_rect), c, r) {
                    if self.show_keybindings {
                        self.show_keybindings = false;
                        self.modal_scroll = 0;
                    } else if self.modal_dismissible_on_outside_click() {
                        if let OverlayModal::ThemePicker { previous, .. } = self.modal {
                            self.theme = previous;
                        }
                        self.modal = OverlayModal::None;
                        self.modal_scroll = 0;
                    }
                    return;
                }
            }
            self.handle_modal_list_click(c, r, cmd_tx);
            return;
        }
        if let Some((_, ac_idx)) = self
            .click_regions
            .autocomplete_rows
            .iter()
            .find(|(rect, _)| rect_contains(Some(*rect), c, r))
            .copied()
        {
            self.autocomplete_cursor = ac_idx;
            self.apply_selected_autocomplete();
            return;
        }
        if let Some(input_rect) = self.input_inner_rect {
            if rect_contains(Some(input_rect), c, r) {
                let rows = super::state::wrap_input_rows(&self.input, input_rect.width as usize);
                let target_row = self.input_scroll + (r - input_rect.y) as usize;
                if let Some(row) = rows.get(target_row) {
                    let target_col = (c - input_rect.x) as usize;
                    self.cursor_pos =
                        super::state::byte_index_at_visual_col(row, &self.input, target_col);
                } else if !rows.is_empty() {
                    self.cursor_pos = self.input.len();
                }
                return;
            }
        }
        if let Some((_, tool_idx)) = self
            .click_regions
            .tool_card_rows
            .iter()
            .find(|(rect, _)| rect_contains(Some(*rect), c, r))
        {
            let idx = *tool_idx;
            let next = if self.expanded_tool == Some(idx) {
                None
            } else {
                Some(idx)
            };
            self.set_expanded_tool(next);
            return;
        }
        if rect_contains(self.click_regions.jump_to_latest_btn, c, r) {
            self.jump_to_bottom();
            return;
        }
        if rect_contains(self.click_regions.composer_mode, c, r) {
            self.cycle_permission_mode(cmd_tx);
            return;
        }
        if rect_contains(self.click_regions.composer_sandbox, c, r) {
            self.toggle_sandbox_mode();
            return;
        }
        if rect_contains(self.click_regions.composer_health, c, r)
            || rect_contains(self.click_regions.attention_doctor_btn, c, r)
            || rect_contains(self.click_regions.diagnose_btn, c, r)
        {
            self.open_doctor_modal();
            return;
        }
        if rect_contains(self.click_regions.composer_model, c, r)
            || rect_contains(self.click_regions.switch_endpoint_btn, c, r)
        {
            if self.model_infos.is_empty() {
                self.modal = OverlayModal::Onboarding(TuiState::fresh_onboarding_state());
            } else {
                self.open_model_picker(Some(cmd_tx));
            }
            return;
        }
        if rect_contains(self.click_regions.attention_drawer_btn, c, r) {
            self.toggle_context_rail();
            return;
        }
        if rect_contains(self.click_regions.inspector_back_btn, c, r) {
            self.active_inspector = ActiveInspector::Chat;
            return;
        }
        if rect_contains(self.click_regions.retry_last_btn, c, r) {
            if !self.busy {
                if let Some(prompt) = self.last_failed_prompt.clone() {
                    self.submit_text(&prompt, cmd_tx, abort_flag);
                }
            }
            return;
        }
        let hit_rail = self
            .click_regions
            .rail_rows
            .iter()
            .find(|(rect, _)| rect_contains(Some(*rect), c, r))
            .map(|(_, insp)| *insp);
        if let Some(insp) = hit_rail {
            self.active_inspector = insp;
            self.rail_overlay_open = false;
            if matches!(insp, ActiveInspector::Lsp | ActiveInspector::Mcp) {
                let _ = cmd_tx.send(WorkerCmd::SyncIntegrations);
            }
        }
    }

    pub fn open_model_picker(&mut self, cmd_tx: Option<&mpsc::Sender<WorkerCmd>>) {
        self.trigger_endpoint_probes(cmd_tx);
        self.modal = OverlayModal::ModelPicker {
            cursor: 0,
            filter: String::new(),
        };
    }

    pub fn handle_mouse(
        &mut self,
        mouse: MouseEvent,
        cmd_tx: &mpsc::Sender<WorkerCmd>,
        abort_flag: &Arc<AtomicBool>,
    ) {
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                if self.pending_approval.is_some() {
                    self.approval_scroll = self.approval_scroll.saturating_sub(3);
                } else if self.active_inspector == ActiveInspector::Diffs
                    && self.modal == OverlayModal::None
                {
                    self.diff_inspector_scroll = self.diff_inspector_scroll.saturating_sub(3);
                } else if !self.scroll_active_modal(-1) {
                    if rect_contains(
                        self.click_regions.autocomplete_popup_rect,
                        mouse.column,
                        mouse.row,
                    ) && !self.active_autocomplete().is_empty()
                    {
                        self.autocomplete_cursor = self.autocomplete_cursor.saturating_sub(1);
                    } else if let Some(input_rect) = self.input_inner_rect {
                        if rect_contains(Some(input_rect), mouse.column, mouse.row)
                            && super::state::wrap_input_rows(&self.input, input_rect.width as usize)
                                .len()
                                > input_rect.height as usize
                        {
                            self.input_scroll = self.input_scroll.saturating_sub(1);
                        } else {
                            self.text_selection = None;
                            self.scroll_up(3);
                        }
                    } else {
                        self.text_selection = None;
                        self.scroll_up(3);
                    }
                }
            }
            MouseEventKind::ScrollDown => {
                if self.pending_approval.is_some() {
                    self.approval_scroll = self.approval_scroll.saturating_add(3);
                } else if self.active_inspector == ActiveInspector::Diffs
                    && self.modal == OverlayModal::None
                {
                    self.diff_inspector_scroll = self.diff_inspector_scroll.saturating_add(3);
                } else if !self.scroll_active_modal(1) {
                    let ac_len = self.active_autocomplete().len();
                    if rect_contains(
                        self.click_regions.autocomplete_popup_rect,
                        mouse.column,
                        mouse.row,
                    ) && ac_len > 0
                    {
                        if self.autocomplete_cursor + 1 < ac_len {
                            self.autocomplete_cursor += 1;
                        }
                    } else if let Some(input_rect) = self.input_inner_rect {
                        let total_rows =
                            super::state::wrap_input_rows(&self.input, input_rect.width as usize)
                                .len();
                        let vis = input_rect.height as usize;
                        if rect_contains(Some(input_rect), mouse.column, mouse.row)
                            && total_rows > vis
                        {
                            let max_scroll = total_rows.saturating_sub(vis);
                            self.input_scroll = (self.input_scroll + 1).min(max_scroll);
                        } else {
                            self.text_selection = None;
                            self.scroll_down(3);
                        }
                    } else {
                        self.text_selection = None;
                        self.scroll_down(3);
                    }
                }
            }
            MouseEventKind::Moved => {
                if self.modal != OverlayModal::None {
                    self.handle_modal_list_hover(mouse.column, mouse.row);
                } else if let Some((_, ac_idx)) = self
                    .click_regions
                    .autocomplete_rows
                    .iter()
                    .find(|(rect, _)| rect_contains(Some(*rect), mouse.column, mouse.row))
                    .copied()
                {
                    self.autocomplete_cursor = ac_idx;
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let (c, r) = (mouse.column, mouse.row);
                self.text_selection = Some(TextSelection {
                    start: (c, r),
                    end: (c, r),
                    dragging: true,
                });
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let (c, r) = (mouse.column, mouse.row);
                if let Some(ref mut sel) = self.text_selection {
                    sel.end = (c, r);
                } else {
                    self.text_selection = Some(TextSelection {
                        start: (c, r),
                        end: (c, r),
                        dragging: true,
                    });
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let (c, r) = (mouse.column, mouse.row);
                let sel = self.text_selection.take();
                if let Some(s) = sel {
                    if s.start != (c, r) || s.start != s.end {
                        let end = if s.start != (c, r) { (c, r) } else { s.end };
                        let text = super::cell_text::extract_selected_text(
                            &self.last_frame_cells,
                            s.start,
                            end,
                        );
                        self.text_selection = Some(TextSelection {
                            start: s.start,
                            end,
                            dragging: false,
                        });
                        if !text.is_empty() {
                            match super::clipboard::copy_to_clipboard(&text) {
                                Ok(_) => {
                                    self.copy_toast = Some((
                                        format!("Copied {} chars", text.chars().count()),
                                        self.tick,
                                    ));
                                }
                                Err(_) => {
                                    self.copy_toast = Some(("Copy failed".into(), self.tick));
                                }
                            }
                        }
                        return;
                    }
                }
                self.handle_left_click(c, r, cmd_tx, abort_flag);
            }
            _ => {}
        }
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
        if key.code != KeyCode::Esc {
            self.last_esc_at = None;
        }
        if (self.show_keybindings || matches!(self.modal, OverlayModal::KeybindingsHelp))
            && matches!(key.code, KeyCode::Esc | KeyCode::Char('?'))
        {
            self.last_esc_at = None;
            self.show_keybindings = false;
            if matches!(self.modal, OverlayModal::KeybindingsHelp) {
                self.modal = OverlayModal::None;
            }
            return;
        }
        if key.code == KeyCode::BackTab && self.modal == OverlayModal::None {
            self.cycle_permission_mode(cmd_tx);
            return;
        }
        if key.code == KeyCode::Esc
            && self.modal == OverlayModal::None
            && self.pending_approval.is_none()
            && self.pending_question.is_none()
            && self.expanded_tool.is_none()
            && self.text_selection.is_some()
        {
            self.last_esc_at = None;
            self.text_selection = None;
            return;
        }
        if key.code == KeyCode::Esc
            && self.modal == OverlayModal::None
            && self.pending_approval.is_none()
            && self.pending_question.is_none()
            && self.expanded_tool.is_none()
            && self.active_inspector != ActiveInspector::Chat
        {
            self.last_esc_at = None;
            self.active_inspector = ActiveInspector::Chat;
            return;
        }
        if key.code == KeyCode::Esc
            && self.modal == OverlayModal::None
            && self.pending_approval.is_none()
            && self.pending_question.is_none()
            && self.expanded_tool.is_none()
            && self.rail_overlay_open
        {
            self.last_esc_at = None;
            self.rail_overlay_open = false;
            return;
        }
        if matches!(key.code, KeyCode::Char('r') | KeyCode::Char('R'))
            && is_plain_char(key)
            && !self.busy
            && self.input.is_empty()
            && self.modal == OverlayModal::None
            && self.pending_approval.is_none()
            && self.pending_question.is_none()
            && self.last_failed_prompt.is_some()
        {
            if let Some(prompt) = self.last_failed_prompt.take() {
                self.submit_text(&prompt, cmd_tx, abort_flag);
                return;
            }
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
                self.dispatch_next_queued = false;
                if !self.queued_prompts.is_empty() {
                    let count = self.queued_prompts.len();
                    self.queued_prompts.clear();
                    self.push_item(
                        TranscriptKind::System,
                        format!("Aborting active turn and cleared {count} queued prompt(s)."),
                    );
                } else {
                    self.push_item(TranscriptKind::System, "Aborting active turn…");
                }
            } else if self.input.is_empty() {
                self.should_quit = true;
                let _ = cmd_tx.send(WorkerCmd::Quit);
            } else {
                self.push_composer_undo_snapshot();
                self.input.clear();
                self.cursor_pos = 0;
                self.input_scroll = 0;
                self.history_index = None;
                self.history_draft.clear();
                self.autocomplete_cursor = 0;
            }
            return;
        }

        if let Some(pending) = self.pending_approval.take() {
            let tool_name = pending.request.tool_name.clone();
            let high_risk = super::approval_ui::is_high_risk_approval(&pending.request);
            let is_read_only = self.mode_label == "read-only";

            // Scroll navigation inside the approval modal
            match key.code {
                KeyCode::Up => {
                    self.approval_scroll = self.approval_scroll.saturating_sub(1);
                    self.pending_approval = Some(pending);
                    return;
                }
                KeyCode::Down => {
                    self.approval_scroll = self.approval_scroll.saturating_add(1);
                    self.pending_approval = Some(pending);
                    return;
                }
                KeyCode::Char('k') if is_plain_char(key) => {
                    self.approval_scroll = self.approval_scroll.saturating_sub(1);
                    self.pending_approval = Some(pending);
                    return;
                }
                KeyCode::Char('j') if is_plain_char(key) => {
                    self.approval_scroll = self.approval_scroll.saturating_add(1);
                    self.pending_approval = Some(pending);
                    return;
                }
                KeyCode::PageUp => {
                    self.approval_scroll = self.approval_scroll.saturating_sub(10);
                    self.pending_approval = Some(pending);
                    return;
                }
                KeyCode::PageDown => {
                    self.approval_scroll = self.approval_scroll.saturating_add(10);
                    self.pending_approval = Some(pending);
                    return;
                }
                KeyCode::Home => {
                    self.approval_scroll = 0;
                    self.pending_approval = Some(pending);
                    return;
                }
                _ => {}
            }

            // Session-scoped shell-prefix allow rule (`p`) for safe shell commands
            if matches!(key.code, KeyCode::Char('p') | KeyCode::Char('P')) && is_plain_char(key) {
                if is_read_only {
                    self.pending_approval = Some(pending);
                    return;
                }
                if let (Some(rule), Some(cmd)) = (
                    super::approval_ui::approval_shell_prefix_rule(&pending.request),
                    super::approval_ui::extract_approval_shell_command(&pending.request),
                ) {
                    if !self.session_allowed_shell_prefixes.contains(&rule.target) {
                        self.session_allowed_shell_prefixes
                            .push(rule.target.clone());
                    }
                    let _ = cmd_tx.send(WorkerCmd::Slash(format!("/allow-shell-prefix {cmd}")));
                    self.push_item(
                        TranscriptKind::System,
                        format!(
                            "Allowed shell prefix '{}' for this session.",
                            rule.target
                        ),
                    );
                    self.approval_scroll = 0;
                    let _ = pending.reply.send(true);
                    return;
                }
                self.toasts.push(
                    super::components::toast::ToastLevel::Warning,
                    "Session prefix allow is unavailable for this command",
                    36,
                );
                self.pending_approval = Some(pending);
                return;
            }

            if is_always_allow_approval_input(key) && is_plain_char(key) {
                if is_read_only || high_risk {
                    if high_risk {
                        self.toasts.push(
                            super::components::toast::ToastLevel::Warning,
                            "High-risk action cannot be session-cached; press [y] to approve once",
                            40,
                        );
                    }
                    self.pending_approval = Some(pending);
                    return;
                }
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
                        let _ =
                            cmd_tx.send(WorkerCmd::Slash(format!("/allow-session {tool_name}")));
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
                self.approval_scroll = 0;
                let _ = pending.reply.send(true);
                return;
            }
            match key.code {
                KeyCode::Enter => {
                    if is_read_only || high_risk {
                        if high_risk {
                            self.toasts.push(
                                super::components::toast::ToastLevel::Warning,
                                "High-risk action requires explicit [y] (Enter disabled)",
                                42,
                            );
                        }
                        self.pending_approval = Some(pending);
                    } else {
                        self.approval_scroll = 0;
                        let _ = pending.reply.send(true);
                        self.push_item(TranscriptKind::System, "Approved tool call.");
                    }
                }
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    if is_read_only {
                        self.pending_approval = Some(pending);
                    } else {
                        self.approval_scroll = 0;
                        let _ = pending.reply.send(true);
                        self.push_item(TranscriptKind::System, "Approved tool call.");
                    }
                }
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                    self.last_esc_at = None;
                    self.approval_scroll = 0;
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
                    self.last_esc_at = None;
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
                        let prev = prev_grapheme_boundary(&pq.answer, pq.cursor);
                        pq.answer.drain(prev..pq.cursor);
                        pq.cursor = prev;
                    }
                    self.pending_question = Some(pq);
                }
                KeyCode::Delete => {
                    if pq.cursor < pq.answer.len() {
                        let next = next_grapheme_boundary(&pq.answer, pq.cursor);
                        pq.answer.drain(pq.cursor..next);
                    }
                    self.pending_question = Some(pq);
                }
                KeyCode::Left => {
                    pq.cursor = prev_grapheme_boundary(&pq.answer, pq.cursor);
                    self.pending_question = Some(pq);
                }
                KeyCode::Right => {
                    pq.cursor = next_grapheme_boundary(&pq.answer, pq.cursor);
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

        if self.composer_chord_ctrl_x {
            self.composer_chord_ctrl_x = false;
            if matches!(key.code, KeyCode::Char('e') | KeyCode::Char('E')) {
                self.pending_external_editor = true;
                return;
            }
        }

        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('e') | KeyCode::Char('E'))
        {
            if !self.tool_records.is_empty() {
                let next = match self.expanded_tool {
                    None => Some(self.tool_records.len() - 1),
                    Some(0) => None,
                    Some(idx) => Some(idx - 1),
                };
                self.set_expanded_tool(next);
            }
            return;
        }

        if let Some(idx) = self.expanded_tool {
            match key.code {
                KeyCode::Esc => {
                    self.last_esc_at = None;
                    if self.expanded_delegated_agent.is_some() {
                        self.expanded_delegated_agent = None;
                    } else {
                        self.expanded_tool = None;
                    }
                    return;
                }
                KeyCode::Char('d') | KeyCode::Char('D') if is_plain_char(key) => {
                    let parent_id = self
                        .tool_id_map
                        .iter()
                        .find_map(|(id, tool_idx)| (*tool_idx == idx).then(|| id.clone()));
                    if let Some(parent_id) =
                        parent_id.filter(|id| self.delegated_agents.contains_key(id))
                    {
                        self.expanded_delegated_agent = (self.expanded_delegated_agent.as_deref()
                            != Some(&parent_id))
                        .then_some(parent_id);
                    }
                    return;
                }
                KeyCode::Left | KeyCode::Up => {
                    self.set_expanded_tool(Some(idx.saturating_sub(1)));
                    return;
                }
                KeyCode::Right | KeyCode::Down => {
                    let last = self.tool_records.len().saturating_sub(1);
                    let next = (idx + 1).min(last);
                    self.set_expanded_tool(Some(next));
                    return;
                }
                KeyCode::Char('y')
                | KeyCode::Char('Y')
                | KeyCode::Char('c')
                | KeyCode::Char('C')
                    if is_plain_char(key) =>
                {
                    let text = self
                        .tool_records
                        .get_mut(idx)
                        .map(|rec| rec.expanded_output());
                    if let Some(text) = text {
                        let _ = super::clipboard::copy_to_clipboard(&text);
                        self.push_item(
                            TranscriptKind::System,
                            format!("Copied {} bytes of tool output via OSC 52.", text.len()),
                        );
                    }
                    return;
                }
                _ => {}
            }
        }

        if self.active_inspector == ActiveInspector::Diffs
            && self.expanded_tool.is_none()
            && self.input.is_empty()
            && !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            match key.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    self.diff_inspector_scroll = self.diff_inspector_scroll.saturating_add(1);
                    return;
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    self.diff_inspector_scroll = self.diff_inspector_scroll.saturating_sub(1);
                    return;
                }
                KeyCode::PageDown => {
                    self.diff_inspector_scroll = self.diff_inspector_scroll.saturating_add(10);
                    return;
                }
                KeyCode::PageUp => {
                    self.diff_inspector_scroll = self.diff_inspector_scroll.saturating_sub(10);
                    return;
                }
                KeyCode::Char('[') => {
                    self.diff_inspector_selected = self.diff_inspector_selected.saturating_sub(1);
                    self.diff_inspector_scroll = 0;
                    return;
                }
                KeyCode::Char(']') => {
                    let max_idx = self.diff_inspector_files().len().saturating_sub(1);
                    self.diff_inspector_selected = (self.diff_inspector_selected + 1).min(max_idx);
                    self.diff_inspector_scroll = 0;
                    return;
                }
                KeyCode::Char('s') => {
                    self.diff_inspector_side_by_side = !self.diff_inspector_side_by_side;
                    return;
                }
                _ => {}
            }
        }

        if key.modifiers.contains(KeyModifiers::ALT) {
            match key.code {
                KeyCode::Char('m') | KeyCode::Char('M') => {
                    self.toggle_mouse_capture();
                    return;
                }
                KeyCode::Char('b') | KeyCode::Char('B') | KeyCode::Left => {
                    self.cursor_pos = prev_word_boundary(&self.input, self.cursor_pos);
                    self.clamp_autocomplete_cursor();
                    return;
                }
                KeyCode::Char('f') | KeyCode::Char('F') | KeyCode::Right => {
                    self.cursor_pos = next_word_boundary(&self.input, self.cursor_pos);
                    self.clamp_autocomplete_cursor();
                    return;
                }
                KeyCode::Backspace => {
                    let cur = clamp_to_grapheme_boundary(&self.input, self.cursor_pos);
                    let prev = prev_word_boundary(&self.input, cur);
                    if prev < cur {
                        self.push_composer_undo_snapshot();
                        self.input.drain(prev..cur);
                        self.cursor_pos = prev;
                        self.history_index = None;
                        self.history_draft.clear();
                        self.autocomplete_cursor = 0;
                    }
                    return;
                }
                KeyCode::Char('Z') => {
                    self.composer_redo();
                    return;
                }
                _ => {}
            }
        }

        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('p') | KeyCode::Char('P') => {
                    self.modal = OverlayModal::ActionPalette {
                        cursor: 0,
                        filter: String::new(),
                    };
                    return;
                }
                KeyCode::Char('b') | KeyCode::Char('B') => {
                    self.toggle_context_rail();
                    return;
                }
                KeyCode::Char('t') | KeyCode::Char('T') => {
                    self.open_theme_picker();
                    return;
                }
                KeyCode::Char('j') | KeyCode::Char('J') => {
                    self.active_inspector = if self.active_inspector == ActiveInspector::Jobs {
                        ActiveInspector::Chat
                    } else {
                        ActiveInspector::Jobs
                    };
                    return;
                }
                KeyCode::Char('g') | KeyCode::Char('G') => {
                    self.pending_external_editor = true;
                    return;
                }
                KeyCode::Char('x') | KeyCode::Char('X') => {
                    self.composer_chord_ctrl_x = true;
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
                KeyCode::Left => {
                    self.cursor_pos = prev_word_boundary(&self.input, self.cursor_pos);
                    self.clamp_autocomplete_cursor();
                    return;
                }
                KeyCode::Right => {
                    self.cursor_pos = next_word_boundary(&self.input, self.cursor_pos);
                    self.clamp_autocomplete_cursor();
                    return;
                }
                KeyCode::Char('w') | KeyCode::Char('W') => {
                    let cur = clamp_to_grapheme_boundary(&self.input, self.cursor_pos);
                    let prev = prev_word_boundary(&self.input, cur);
                    if prev < cur {
                        self.push_composer_undo_snapshot();
                        self.input.drain(prev..cur);
                        self.cursor_pos = prev;
                        self.history_index = None;
                        self.history_draft.clear();
                        self.autocomplete_cursor = 0;
                    }
                    return;
                }
                KeyCode::Char('u') | KeyCode::Char('U') => {
                    let cur = clamp_to_grapheme_boundary(&self.input, self.cursor_pos);
                    let (line_start, _) = current_line_bounds(&self.input, cur);
                    if line_start < cur {
                        self.push_composer_undo_snapshot();
                        self.input.drain(line_start..cur);
                        self.cursor_pos = line_start;
                        self.history_index = None;
                        self.history_draft.clear();
                        self.autocomplete_cursor = 0;
                    }
                    return;
                }
                KeyCode::Char('k') | KeyCode::Char('K') => {
                    let cur = clamp_to_grapheme_boundary(&self.input, self.cursor_pos);
                    let (_, line_end) = current_line_bounds(&self.input, cur);
                    if cur < line_end {
                        self.push_composer_undo_snapshot();
                        self.input.drain(cur..line_end);
                        self.history_index = None;
                        self.history_draft.clear();
                        self.autocomplete_cursor = 0;
                    } else if cur < self.input.len() && self.input.as_bytes()[cur] == b'\n' {
                        self.push_composer_undo_snapshot();
                        self.input.drain(cur..cur + 1);
                        self.history_index = None;
                        self.history_draft.clear();
                        self.autocomplete_cursor = 0;
                    }
                    return;
                }
                KeyCode::Char('z') | KeyCode::Char('Z') => {
                    self.composer_undo();
                    return;
                }
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    self.composer_redo();
                    return;
                }
                KeyCode::Up => {
                    self.scroll_up(1);
                    return;
                }
                KeyCode::Down => {
                    self.scroll_down(1);
                    return;
                }
                KeyCode::Home => {
                    self.jump_to_top();
                    return;
                }
                KeyCode::End => {
                    self.jump_to_bottom();
                    return;
                }
                _ => {}
            }
        }

        let ac_len = self.active_autocomplete().len();
        match key.code {
            KeyCode::F(1) => {
                self.modal = OverlayModal::Onboarding(TuiState::fresh_onboarding_state());
            }
            KeyCode::F(2) => {
                self.open_model_picker(Some(cmd_tx));
            }
            KeyCode::F(3) => self.modal = OverlayModal::Settings { cursor: 0 },
            KeyCode::F(4) => {
                self.modal_scroll = 0;
                self.modal = OverlayModal::Integrations;
                let _ = cmd_tx.send(WorkerCmd::SyncIntegrations);
            }
            KeyCode::F(5) => {
                self.modal_scroll = 0;
                self.modal = OverlayModal::Plan;
            }
            KeyCode::F(6) => {
                self.refresh_sessions();
                self.modal = OverlayModal::Sessions { cursor: 0 };
            }
            KeyCode::F(7) => self.modal = OverlayModal::Jobs { cursor: 0 },
            KeyCode::F(8) => {
                self.modal_scroll = 0;
                self.modal = OverlayModal::RoutingExplain;
            }
            KeyCode::F(9) => {
                self.modal_scroll = 0;
                self.modal = OverlayModal::Audit;
            }
            KeyCode::F(10) => {
                self.modal_scroll = 0;
                self.modal = OverlayModal::Policy;
            }
            KeyCode::F(12) => {
                self.open_doctor_modal();
            }
            KeyCode::Tab if ac_len > 0 => {
                self.apply_selected_autocomplete();
            }
            KeyCode::PageUp => {
                self.scroll_up(self.page_scroll_step());
            }
            KeyCode::PageDown => {
                self.scroll_down(self.page_scroll_step());
            }
            KeyCode::Up => {
                let moved = if let Some(input_rect) = self.input_inner_rect {
                    if input_rect.width > 0 {
                        move_cursor_visual_vertical(
                            &self.input,
                            self.cursor_pos,
                            input_rect.width as usize,
                            true,
                        )
                    } else {
                        move_cursor_vertical(&self.input, self.cursor_pos, true)
                    }
                } else {
                    move_cursor_vertical(&self.input, self.cursor_pos, true)
                };
                if ac_len > 0 && self.history_index.is_none() {
                    self.autocomplete_cursor = self.autocomplete_cursor.saturating_sub(1);
                } else if let Some(new_pos) = moved {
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
                    self.input_scroll = 0;
                    self.autocomplete_cursor = 0;
                }
            }
            KeyCode::Down => {
                let moved = if let Some(input_rect) = self.input_inner_rect {
                    if input_rect.width > 0 {
                        move_cursor_visual_vertical(
                            &self.input,
                            self.cursor_pos,
                            input_rect.width as usize,
                            false,
                        )
                    } else {
                        move_cursor_vertical(&self.input, self.cursor_pos, false)
                    }
                } else {
                    move_cursor_vertical(&self.input, self.cursor_pos, false)
                };
                if ac_len > 0 && self.history_index.is_none() {
                    if self.autocomplete_cursor + 1 < ac_len {
                        self.autocomplete_cursor += 1;
                    }
                } else if let Some(new_pos) = moved {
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
                    self.input_scroll = 0;
                    self.autocomplete_cursor = 0;
                }
            }
            KeyCode::Enter
                if key
                    .modifiers
                    .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) =>
            {
                self.push_composer_undo_snapshot();
                let pos = clamp_to_grapheme_boundary(&self.input, self.cursor_pos);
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
                self.input_scroll = 0;
                self.composer_undo_stack.clear();
                self.composer_redo_stack.clear();
                self.history_index = None;
                self.history_draft.clear();
                self.autocomplete_cursor = 0;
                self.submit_text(&text, cmd_tx, abort_flag);
            }
            KeyCode::Backspace => {
                let cur = clamp_to_grapheme_boundary(&self.input, self.cursor_pos);
                if cur > 0 {
                    let prev = prev_grapheme_boundary(&self.input, cur);
                    self.push_composer_undo_snapshot();
                    self.input.drain(prev..cur);
                    self.cursor_pos = prev;
                    self.history_index = None;
                    self.history_draft.clear();
                    self.autocomplete_cursor = 0;
                }
            }
            KeyCode::Delete => {
                let cur = clamp_to_grapheme_boundary(&self.input, self.cursor_pos);
                if cur < self.input.len() {
                    let next = next_grapheme_boundary(&self.input, cur);
                    self.push_composer_undo_snapshot();
                    self.input.drain(cur..next);
                    self.cursor_pos = cur;
                    self.history_index = None;
                    self.history_draft.clear();
                    self.autocomplete_cursor = 0;
                }
            }
            KeyCode::Left => {
                self.cursor_pos = prev_grapheme_boundary(&self.input, self.cursor_pos);
                self.clamp_autocomplete_cursor();
            }
            KeyCode::Right => {
                self.cursor_pos = next_grapheme_boundary(&self.input, self.cursor_pos);
                self.clamp_autocomplete_cursor();
            }
            KeyCode::Home => {
                if self.input.is_empty() {
                    self.jump_to_top();
                } else {
                    let (line_start, _) = current_line_bounds(&self.input, self.cursor_pos);
                    self.cursor_pos = line_start;
                    self.clamp_autocomplete_cursor();
                }
            }
            KeyCode::End => {
                if self.input.is_empty() && self.scroll_from_bottom > 0 {
                    self.jump_to_bottom();
                } else {
                    let (_, line_end) = current_line_bounds(&self.input, self.cursor_pos);
                    self.cursor_pos = line_end;
                    self.clamp_autocomplete_cursor();
                }
            }
            KeyCode::Char(c) if is_plain_char(key) => {
                self.push_composer_undo_snapshot();
                let pos = clamp_to_grapheme_boundary(&self.input, self.cursor_pos);
                self.input.insert(pos, c);
                self.cursor_pos = pos + c.len_utf8();
                self.history_index = None;
                self.history_draft.clear();
                self.autocomplete_cursor = 0;
            }
            KeyCode::Esc => {
                self.handle_chat_escape(key, cmd_tx, abort_flag);
            }
            _ => {}
        }
    }

    fn handle_chat_escape(
        &mut self,
        key: KeyEvent,
        cmd_tx: &mpsc::Sender<WorkerCmd>,
        abort_flag: &Arc<AtomicBool>,
    ) {
        // Require two distinct Esc presses; ignore keyboard key-repeat events.
        if key.kind == KeyEventKind::Repeat {
            return;
        }
        let now = Instant::now();
        let within_window = self
            .last_esc_at
            .is_some_and(|prev| now.saturating_duration_since(prev) <= DOUBLE_ESC_EXIT_WINDOW);
        if within_window {
            self.last_esc_at = None;
            abort_flag.store(true, Ordering::SeqCst);
            self.should_quit = true;
            let _ = cmd_tx.send(WorkerCmd::Quit);
            return;
        }
        self.last_esc_at = Some(now);
        if self.busy {
            abort_flag.store(true, Ordering::SeqCst);
            self.dispatch_next_queued = false;
            if !self.queued_prompts.is_empty() {
                let count = self.queued_prompts.len();
                self.queued_prompts.clear();
                self.push_item(
                    TranscriptKind::System,
                    format!("Aborting active turn and cleared {count} queued prompt(s)."),
                );
            } else {
                self.push_item(TranscriptKind::System, "Aborting active turn…");
            }
            self.toasts.push(
                super::components::toast::ToastLevel::Info,
                "Aborting turn — press Esc again to exit Champ",
                DOUBLE_ESC_TOAST_TICKS,
            );
        } else {
            self.toasts.push(
                super::components::toast::ToastLevel::Info,
                "Press Esc again to exit Champ",
                DOUBLE_ESC_TOAST_TICKS,
            );
        }
    }

    fn handle_modal_key(&mut self, key: KeyEvent, cmd_tx: &mpsc::Sender<WorkerCmd>) {
        if key.code == KeyCode::Esc {
            self.last_esc_at = None;
        }
        if let OverlayModal::ConfirmPruneStaleSessions { cursor, .. } = self.modal.clone() {
            match key.code {
                KeyCode::Enter => {
                    let stale_rows: Vec<SessionRow> = self
                        .available_sessions
                        .iter()
                        .filter(|s| s.stale)
                        .cloned()
                        .collect();
                    let mut deleted = 0usize;
                    let mut failed = 0usize;
                    for row in stale_rows {
                        match crate::session::delete_session_from_path(
                            &self.workspace,
                            &row.id,
                            &row.path,
                        ) {
                            Ok(()) => {
                                self.available_sessions.retain(|s| s.path != row.path);
                                deleted += 1;
                            }
                            Err(_) => failed += 1,
                        }
                    }
                    if failed > 0 {
                        self.push_item(
                            TranscriptKind::System,
                            format!("Pruned {deleted} stale session(s) ({failed} failed)."),
                        );
                    } else {
                        self.push_item(
                            TranscriptKind::System,
                            format!("Pruned {deleted} stale session(s)."),
                        );
                    }
                    let next_cursor = if self.available_sessions.is_empty() {
                        0
                    } else {
                        cursor.min(self.available_sessions.len() - 1)
                    };
                    self.modal = OverlayModal::Sessions {
                        cursor: next_cursor,
                    };
                }
                KeyCode::Esc => {
                    self.modal = OverlayModal::Sessions { cursor };
                }
                _ => {}
            }
            return;
        }
        if let OverlayModal::ConfirmSessionDelete { cursor, row } = self.modal.clone() {
            match resolve_session_delete_confirmation(&self.workspace, &row, key.code) {
                SessionDeleteConfirmation::Confirmed(result) => {
                    match result {
                        Ok(()) => {
                            self.available_sessions
                                .retain(|session| session.path != row.path);
                            self.push_item(
                                TranscriptKind::System,
                                format!("Deleted session {}.", row.id),
                            );
                        }
                        Err(e) => {
                            self.push_item(TranscriptKind::System, format!("Delete failed: {e}"));
                        }
                    }
                    let next_cursor = if self.available_sessions.is_empty() {
                        0
                    } else {
                        cursor.min(self.available_sessions.len() - 1)
                    };
                    self.modal = OverlayModal::Sessions {
                        cursor: next_cursor,
                    };
                }
                SessionDeleteConfirmation::Cancelled => {
                    self.modal = OverlayModal::Sessions { cursor };
                }
                SessionDeleteConfirmation::Pending => {}
            }
            return;
        }
        if matches!(self.modal, OverlayModal::ModelPicker { .. }) {
            self.handle_model_picker_key(key, cmd_tx);
            return;
        }
        if matches!(self.modal, OverlayModal::Onboarding(_)) {
            self.handle_onboarding_key(key, cmd_tx);
            return;
        }
        if matches!(self.modal, OverlayModal::Endpoints(_)) {
            self.handle_endpoints_key(key, cmd_tx);
            return;
        }
        if matches!(self.modal, OverlayModal::ActionPalette { .. }) {
            self.handle_action_palette_key(key, cmd_tx);
            return;
        }
        if matches!(self.modal, OverlayModal::ThemePicker { .. }) {
            self.handle_theme_picker_key(key);
            return;
        }
        match key.code {
            KeyCode::Esc => {
                self.modal = OverlayModal::None;
                self.modal_scroll = 0;
            }
            KeyCode::Char('d') | KeyCode::Char('D') if is_plain_char(key) => {
                self.show_technical_details = !self.show_technical_details;
            }
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Char('c') | KeyCode::Char('C')
                if is_plain_char(key) && matches!(self.modal, OverlayModal::Logs) =>
            {
                let lines = crate::diag_log::tail_lines(120);
                let text = lines.join("\n");
                let _ = super::clipboard::copy_to_clipboard(&text);
                self.push_item(
                    TranscriptKind::System,
                    format!("Copied {} diagnostic log line(s) via OSC 52.", lines.len()),
                );
            }
            KeyCode::Up => match &mut self.modal {
                OverlayModal::Settings { cursor }
                | OverlayModal::Sessions { cursor }
                | OverlayModal::Jobs { cursor } => {
                    *cursor = cursor.saturating_sub(1);
                }
                OverlayModal::Logs => {
                    self.logs_scroll = self.logs_scroll.saturating_sub(1);
                }
                OverlayModal::Doctor
                | OverlayModal::Details
                | OverlayModal::Plan
                | OverlayModal::Integrations
                | OverlayModal::Audit
                | OverlayModal::Policy
                | OverlayModal::RoutingExplain
                | OverlayModal::KeybindingsHelp => {
                    self.modal_scroll = self.modal_scroll.saturating_sub(1);
                }
                _ => {}
            },
            KeyCode::Down => match &mut self.modal {
                OverlayModal::Settings { cursor } => {
                    if *cursor + 1 < 5 {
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
                OverlayModal::Logs => {
                    self.logs_scroll = self.logs_scroll.saturating_add(1);
                }
                OverlayModal::Doctor
                | OverlayModal::Details
                | OverlayModal::Plan
                | OverlayModal::Integrations
                | OverlayModal::Audit
                | OverlayModal::Policy
                | OverlayModal::RoutingExplain
                | OverlayModal::KeybindingsHelp => {
                    self.modal_scroll = self.modal_scroll.saturating_add(1);
                }
                _ => {}
            },
            KeyCode::Char('k') | KeyCode::Char('K') if is_plain_char(key) => {
                if let OverlayModal::Sessions { cursor } = &self.modal {
                    if let Some(row) = self.available_sessions.get(*cursor).cloned() {
                        self.modal = OverlayModal::ConfirmSessionDelete {
                            cursor: *cursor,
                            row,
                        };
                    }
                }
            }
            KeyCode::Delete => {
                if let OverlayModal::Sessions { cursor } = &self.modal {
                    if let Some(row) = self.available_sessions.get(*cursor).cloned() {
                        self.modal = OverlayModal::ConfirmSessionDelete {
                            cursor: *cursor,
                            row,
                        };
                    }
                }
            }
            KeyCode::Char('e') | KeyCode::Char('E') if is_plain_char(key) => {
                if let OverlayModal::Sessions { cursor } = &self.modal {
                    if let Some(row) = self.available_sessions.get(*cursor).cloned() {
                        match crate::session::export_session(&self.workspace, &row.id, true) {
                            Ok(body) => {
                                let out_dir = self.workspace.join(".champ").join("exports");
                                let out_path = out_dir.join(format!("{}.md", row.id));
                                let write_res = std::fs::create_dir_all(&out_dir)
                                    .and_then(|()| std::fs::write(&out_path, body));
                                match write_res {
                                    Ok(()) => self.push_item(
                                        TranscriptKind::System,
                                        format!(
                                            "Exported redacted session '{}' to {}",
                                            row.id,
                                            out_path.display()
                                        ),
                                    ),
                                    Err(e) => self.push_item(
                                        TranscriptKind::System,
                                        format!("Export write failed: {e}"),
                                    ),
                                }
                            }
                            Err(e) => self.push_item(
                                TranscriptKind::System,
                                format!("Export failed: {e}"),
                            ),
                        }
                    }
                }
            }
            KeyCode::Char('p') | KeyCode::Char('P') if is_plain_char(key) => {
                if let OverlayModal::Sessions { cursor } = &self.modal {
                    let count = self.available_sessions.iter().filter(|s| s.stale).count();
                    if count > 0 {
                        self.modal = OverlayModal::ConfirmPruneStaleSessions {
                            cursor: *cursor,
                            count,
                        };
                    } else {
                        self.push_item(
                            TranscriptKind::System,
                            "No stale sessions (>7 days unused) to prune.",
                        );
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
                            self.open_theme_picker();
                        }
                        4 => {
                            self.open_endpoints_modal();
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
                            let _ = cmd_tx.send(WorkerCmd::ResumeSession {
                                id: row.id,
                                path: row.path,
                            });
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn handle_action_palette_key(&mut self, key: KeyEvent, cmd_tx: &mpsc::Sender<WorkerCmd>) {
        let OverlayModal::ActionPalette { cursor, filter } = &self.modal else {
            return;
        };
        let mut cur = *cursor;
        let mut next_filter = filter.clone();

        match key.code {
            KeyCode::Esc => {
                if !next_filter.is_empty() {
                    next_filter.clear();
                    self.modal = OverlayModal::ActionPalette {
                        cursor: 0,
                        filter: next_filter,
                    };
                } else {
                    self.modal = OverlayModal::None;
                    self.modal_scroll = 0;
                }
            }
            KeyCode::Up => {
                cur = cur.saturating_sub(1);
                self.modal = OverlayModal::ActionPalette {
                    cursor: cur,
                    filter: next_filter,
                };
            }
            KeyCode::Down => {
                let n = filtered_palette_actions(&next_filter).len();
                if cur + 1 < n {
                    cur += 1;
                }
                self.modal = OverlayModal::ActionPalette {
                    cursor: cur,
                    filter: next_filter,
                };
            }
            KeyCode::Backspace => {
                next_filter.pop();
                self.modal = OverlayModal::ActionPalette {
                    cursor: 0,
                    filter: next_filter,
                };
            }
            KeyCode::Char(c) if is_plain_char(key) => {
                next_filter.push(c);
                self.modal = OverlayModal::ActionPalette {
                    cursor: 0,
                    filter: next_filter,
                };
            }
            KeyCode::Enter => {
                let chosen = filtered_palette_actions(&next_filter)
                    .get(cur)
                    .map(|(id, _)| *id);
                self.modal = OverlayModal::None;
                match chosen {
                    Some("model") => {
                        self.open_model_picker(Some(cmd_tx));
                    }
                    Some("models") => {
                        self.open_models_manager_modal();
                    }
                    Some("onboard") => {
                        self.modal = OverlayModal::Onboarding(TuiState::fresh_onboarding_state());
                    }
                    Some("endpoints") => {
                        self.open_endpoints_modal();
                    }
                    Some("mode") => self.cycle_permission_mode(cmd_tx),
                    Some("rail") => self.toggle_context_rail(),
                    Some("jobs") => self.active_inspector = ActiveInspector::Jobs,
                    Some("diffs") => self.active_inspector = ActiveInspector::Diffs,
                    Some("plan") => self.active_inspector = ActiveInspector::Plan,
                    Some("mcp") => {
                        self.active_inspector = ActiveInspector::Mcp;
                        self.rail_overlay_open = false;
                        let _ = cmd_tx.send(WorkerCmd::SyncIntegrations);
                    }
                    Some("lsp") => {
                        self.active_inspector = ActiveInspector::Lsp;
                        self.rail_overlay_open = false;
                        let _ = cmd_tx.send(WorkerCmd::SyncIntegrations);
                    }
                    Some("logs") => {
                        self.modal = OverlayModal::Logs;
                        self.logs_scroll = 0;
                    }
                    Some("audit") => {
                        self.modal = OverlayModal::Audit;
                        self.modal_scroll = 0;
                    }
                    Some("policy") => {
                        self.modal = OverlayModal::Policy;
                        self.modal_scroll = 0;
                    }
                    Some("routing") => {
                        self.modal = OverlayModal::RoutingExplain;
                        self.modal_scroll = 0;
                    }
                    Some("settings") => {
                        self.modal = OverlayModal::Settings { cursor: 0 };
                    }
                    Some("doctor") => self.open_doctor_modal(),
                    Some("theme") => {
                        self.open_theme_picker();
                    }
                    Some("sessions") => {
                        self.refresh_sessions();
                        self.modal = OverlayModal::Sessions { cursor: 0 };
                    }
                    Some("help") => {
                        self.show_keybindings = false;
                        self.modal = OverlayModal::KeybindingsHelp;
                        self.modal_scroll = 0;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    pub fn open_endpoints_modal(&mut self) {
        self.trigger_endpoint_probes(None);
        self.modal = OverlayModal::Endpoints(Box::new(EndpointModalMode::List { cursor: 0 }));
    }

    pub fn open_models_manager_modal(&mut self) {
        self.refresh_endpoints();
        let active_ep = self
            .available_endpoints
            .iter()
            .find(|e| !self.active_endpoint_id.is_empty() && e.id == self.active_endpoint_id)
            .or_else(|| self.available_endpoints.iter().find(|e| e.enabled))
            .or_else(|| self.available_endpoints.first())
            .cloned();
        if let Some(ep) = active_ep {
            let models = crate::provider_cmd::list_endpoint_models(&ep.id).unwrap_or_default();
            self.modal = OverlayModal::Endpoints(Box::new(EndpointModalMode::Models {
                endpoint_id: ep.id,
                endpoint_name: ep.name,
                cursor: 0,
                models,
                filter: String::new(),
                searching: false,
                edit_mode: super::state::EndpointModelEditMode::None,
                notice: None,
                error: None,
            }));
        } else {
            self.open_endpoints_modal();
        }
    }

    fn handle_endpoints_key(&mut self, key: KeyEvent, cmd_tx: &mpsc::Sender<WorkerCmd>) {
        let OverlayModal::Endpoints(mut mode) = self.modal.clone() else {
            return;
        };
        match *mode {
            EndpointModalMode::List { mut cursor } => match key.code {
                KeyCode::Esc => {
                    self.modal = OverlayModal::None;
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    cursor = cursor.saturating_sub(1);
                    self.modal =
                        OverlayModal::Endpoints(Box::new(EndpointModalMode::List { cursor }));
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if cursor + 1 < self.available_endpoints.len() {
                        cursor += 1;
                    }
                    self.modal =
                        OverlayModal::Endpoints(Box::new(EndpointModalMode::List { cursor }));
                }
                KeyCode::Char('n') | KeyCode::Char('N') if is_plain_char(key) => {
                    self.modal = OverlayModal::Onboarding(TuiState::fresh_onboarding_state());
                }
                KeyCode::Char('e') | KeyCode::Char('E') if is_plain_char(key) => {
                if let OverlayModal::Sessions { cursor } = &self.modal {
                    if let Some(row) = self.available_sessions.get(*cursor).cloned() {
                        match crate::session::export_session(&self.workspace, &row.id, true) {
                            Ok(body) => {
                                let out_dir = self.workspace.join(".champ").join("exports");
                                let out_path = out_dir.join(format!("{}.md", row.id));
                                let write_res = std::fs::create_dir_all(&out_dir)
                                    .and_then(|()| std::fs::write(&out_path, body));
                                match write_res {
                                    Ok(()) => self.push_item(
                                        TranscriptKind::System,
                                        format!(
                                            "Exported redacted session '{}' to {}",
                                            row.id,
                                            out_path.display()
                                        ),
                                    ),
                                    Err(e) => self.push_item(
                                        TranscriptKind::System,
                                        format!("Export write failed: {e}"),
                                    ),
                                }
                            }
                            Err(e) => self.push_item(
                                TranscriptKind::System,
                                format!("Export failed: {e}"),
                            ),
                        }
                    }
                }
            }
            KeyCode::Char('p') | KeyCode::Char('P') if is_plain_char(key) => {
                    self.trigger_endpoint_probes(None);
                }
                KeyCode::Char('y') | KeyCode::Char('c') if is_plain_char(key) => {
                    if let Some(ep) = self.available_endpoints.get(cursor) {
                        let _ = super::clipboard::copy_to_clipboard(&ep.base_url);
                        self.copy_toast = Some((format!("Copied {}", ep.base_url), self.tick));
                    }
                }
                KeyCode::Char('e') | KeyCode::Char('E') | KeyCode::Enter => {
                    if let Some(ep) = self.available_endpoints.get(cursor).cloned() {
                        self.modal = OverlayModal::Endpoints(Box::new(EndpointModalMode::Edit {
                            id: ep.id,
                            field: 0,
                            name: super::text_editor::SingleLineEditor::new(ep.name),
                            base_url: super::text_editor::SingleLineEditor::new(ep.base_url),
                            enabled: ep.enabled,
                            credential: super::text_editor::SingleLineEditor::new_secret(""),
                            clear_credential: false,
                            error: None,
                        }));
                    }
                }
                KeyCode::Char('m') | KeyCode::Char('M') if is_plain_char(key) => {
                    if let Some(ep) = self.available_endpoints.get(cursor).cloned() {
                        let models =
                            crate::provider_cmd::list_endpoint_models(&ep.id).unwrap_or_default();
                        self.modal = OverlayModal::Endpoints(Box::new(EndpointModalMode::Models {
                            endpoint_id: ep.id,
                            endpoint_name: ep.name,
                            cursor: 0,
                            models,
                            filter: String::new(),
                            searching: false,
                            edit_mode: super::state::EndpointModelEditMode::None,
                            notice: None,
                            error: None,
                        }));
                    }
                }
                KeyCode::Char('t') | KeyCode::Char('T') if is_plain_char(key) => {
                    if let Some(ep) = self.available_endpoints.get(cursor).cloned() {
                        let flag = if ep.enabled {
                            "--disabled"
                        } else {
                            "--enabled"
                        };
                        let argv = vec![
                            "provider".to_string(),
                            "edit".to_string(),
                            ep.id.clone(),
                            flag.to_string(),
                        ];
                        let (code, out, err) = crate::provider_cmd::run_provider(&argv);
                        if code == 0 {
                            self.refresh_endpoints();
                            self.refresh_models();
                            let msg = out.trim();
                            self.push_item(
                                TranscriptKind::System,
                                if msg.is_empty() {
                                    format!("Toggled endpoint {}.", ep.id)
                                } else {
                                    msg.to_string()
                                },
                            );
                        } else {
                            self.push_item(
                                TranscriptKind::Error,
                                format!("Failed to update endpoint {}: {}", ep.id, err.trim()),
                            );
                        }
                    }
                }
                KeyCode::Char('d') | KeyCode::Char('D') | KeyCode::Delete => {
                    if let Some(ep) = self.available_endpoints.get(cursor).cloned() {
                        self.modal =
                            OverlayModal::Endpoints(Box::new(EndpointModalMode::ConfirmDelete {
                                id: ep.id,
                                name: ep.name,
                            }));
                    }
                }
                _ => {}
            },
            EndpointModalMode::Edit {
                id,
                mut field,
                mut name,
                mut base_url,
                mut enabled,
                mut credential,
                mut clear_credential,
                mut error,
            } => {
                let mut should_submit = false;
                match key.code {
                    KeyCode::Esc => {
                        let cur = self
                            .available_endpoints
                            .iter()
                            .position(|e| e.id == id)
                            .unwrap_or(0);
                        self.modal = OverlayModal::Endpoints(Box::new(EndpointModalMode::List {
                            cursor: cur,
                        }));
                        return;
                    }
                    KeyCode::Up | KeyCode::BackTab => {
                        field = field.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Tab => {
                        if field < 4 {
                            field += 1;
                        }
                    }
                    KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right if field == 2 => {
                        enabled = !enabled;
                    }
                    KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right if field == 4 => {
                        clear_credential = !clear_credential;
                    }
                    KeyCode::Enter => {
                        should_submit = true;
                    }
                    _ => {
                        let consumed = match field {
                            0 => name.handle_key(key),
                            1 => base_url.handle_key(key),
                            3 => credential.handle_key(key),
                            _ => false,
                        };
                        if consumed {
                            error = None;
                        }
                    }
                }
                if should_submit {
                    let trimmed_name = name.text().trim();
                    let trimmed_url = base_url.text().trim();
                    if trimmed_name.is_empty() {
                        error = Some("Name cannot be empty.".into());
                    } else if trimmed_url.is_empty() {
                        error = Some("Base URL cannot be empty.".into());
                    } else {
                        let mut argv = vec![
                            "provider".to_string(),
                            "edit".to_string(),
                            id.clone(),
                            "--name".to_string(),
                            trimmed_name.to_string(),
                            "--base-url".to_string(),
                            trimmed_url.to_string(),
                            if enabled { "--enabled" } else { "--disabled" }.to_string(),
                        ];
                        let cred = credential.text().trim();
                        if clear_credential {
                            argv.push("--clear-credential".to_string());
                        } else if let Some(var) = cred.strip_prefix("env:") {
                            let v = var.trim();
                            if v.is_empty() {
                                error = Some("Env var after env: cannot be empty.".into());
                            } else {
                                argv.push("--api-key-env".to_string());
                                argv.push(v.to_string());
                            }
                        } else if !cred.is_empty() {
                            argv.push("--api-key".to_string());
                            argv.push(cred.to_string());
                        }
                        if error.is_none() {
                            let (code, out, err) = crate::provider_cmd::run_provider(&argv);
                            if code == 0 {
                                self.refresh_endpoints();
                                self.refresh_models();
                                let cur = self
                                    .available_endpoints
                                    .iter()
                                    .position(|e| e.id == id)
                                    .unwrap_or(0);
                                let msg = out.trim();
                                self.push_item(
                                    TranscriptKind::System,
                                    if msg.is_empty() {
                                        format!("Updated endpoint {id}.")
                                    } else {
                                        msg.to_string()
                                    },
                                );
                                self.modal =
                                    OverlayModal::Endpoints(Box::new(EndpointModalMode::List {
                                        cursor: cur,
                                    }));
                                return;
                            } else {
                                error = Some(crate::security::scrub_secrets_in_text(err.trim()));
                            }
                        }
                    }
                }
                *mode = EndpointModalMode::Edit {
                    id,
                    field,
                    name,
                    base_url,
                    enabled,
                    credential,
                    clear_credential,
                    error,
                };
                self.modal = OverlayModal::Endpoints(mode);
            }
            EndpointModalMode::Models {
                endpoint_id,
                endpoint_name,
                mut cursor,
                mut models,
                mut filter,
                mut searching,
                mut edit_mode,
                mut notice,
                mut error,
            } => {
                use super::state::{filter_endpoint_models, EndpointModelEditMode};
                if searching {
                    match key.code {
                        KeyCode::Esc => {
                            filter.clear();
                            searching = false;
                            cursor = 0;
                        }
                        KeyCode::Enter => {
                            searching = false;
                            cursor = 0;
                        }
                        KeyCode::Backspace => {
                            filter.pop();
                            cursor = 0;
                        }
                        KeyCode::Char(c) if is_plain_char(key) => {
                            filter.push(c);
                            cursor = 0;
                        }
                        _ => {}
                    }
                    *mode = EndpointModalMode::Models {
                        endpoint_id,
                        endpoint_name,
                        cursor,
                        models,
                        filter,
                        searching,
                        edit_mode,
                        notice,
                        error,
                    };
                    self.modal = OverlayModal::Endpoints(mode);
                    return;
                }

                let visible_ids: Vec<String> = filter_endpoint_models(&models, &filter)
                    .into_iter()
                    .map(|m| m.id.clone())
                    .collect();
                let selected_entry = visible_ids
                    .get(cursor.min(visible_ids.len().saturating_sub(1)))
                    .and_then(|id| models.iter().find(|m| &m.id == id))
                    .cloned();

                match edit_mode {
                    EndpointModelEditMode::None => match key.code {
                        KeyCode::Esc => {
                            if !filter.is_empty() {
                                filter.clear();
                                cursor = 0;
                                error = None;
                            } else {
                                let cur = self
                                    .available_endpoints
                                    .iter()
                                    .position(|e| e.id == endpoint_id)
                                    .unwrap_or(0);
                                self.modal =
                                    OverlayModal::Endpoints(Box::new(EndpointModalMode::List {
                                        cursor: cur,
                                    }));
                                return;
                            }
                        }
                        KeyCode::Char('/') if is_plain_char(key) => {
                            searching = true;
                            cursor = 0;
                            error = None;
                        }
                        KeyCode::Up | KeyCode::Char('k') => {
                            cursor = cursor.saturating_sub(1);
                            error = None;
                        }
                        KeyCode::Down | KeyCode::Char('j') => {
                            if cursor + 1 < visible_ids.len() {
                                cursor += 1;
                            }
                            error = None;
                        }
                        KeyCode::Char('a') | KeyCode::Char('A') if is_plain_char(key) => {
                            edit_mode = EndpointModelEditMode::Add {
                                input: super::text_editor::SingleLineEditor::new(""),
                            };
                            error = None;
                        }
                        KeyCode::Char('e') | KeyCode::Char('E') | KeyCode::Enter => {
                            if let Some(m) = selected_entry.as_ref() {
                                edit_mode = EndpointModelEditMode::Rename {
                                    old_id: m.id.clone(),
                                    input: super::text_editor::SingleLineEditor::new(m.id.clone()),
                                };
                                error = None;
                            }
                        }
                        KeyCode::Char('c') | KeyCode::Char('C') if is_plain_char(key) => {
                            if let Some(m) = selected_entry.as_ref() {
                                edit_mode = EndpointModelEditMode::EditCaps {
                                    model_id: m.id.clone(),
                                    input: super::text_editor::SingleLineEditor::new(
                                        m.caps.join(", "),
                                    ),
                                };
                                error = None;
                            }
                        }
                        KeyCode::Char('w') | KeyCode::Char('W') if is_plain_char(key) => {
                            if let Some(m) = selected_entry.as_ref() {
                                let initial = m
                                    .context_window
                                    .map(|n| n.to_string())
                                    .unwrap_or_default();
                                edit_mode = EndpointModelEditMode::EditContextWindow {
                                    model_id: m.id.clone(),
                                    input: super::text_editor::SingleLineEditor::new(initial),
                                };
                                error = None;
                            }
                        }
                        KeyCode::Char('v') | KeyCode::Char('V') if is_plain_char(key) => {
                            if let Some(m) = selected_entry.as_ref() {
                                match crate::provider_cmd::verify_model_on_endpoint(
                                    &endpoint_id,
                                    &m.id,
                                ) {
                                    Ok(true) => {
                                        error = None;
                                        notice = Some(format!(
                                            "Verified: '{}' is advertised by the endpoint.",
                                            m.id
                                        ));
                                    }
                                    Ok(false) => {
                                        error = None;
                                        notice = Some(format!(
                                            "Model '{}' was not returned by endpoint discovery.",
                                            m.id
                                        ));
                                    }
                                    Err(e) => {
                                        error = Some(format!(
                                            "Verification failed: {}",
                                            crate::security::scrub_secrets_in_text(e.trim())
                                        ));
                                    }
                                }
                            }
                        }
                        KeyCode::Char('d') | KeyCode::Char('D') | KeyCode::Delete => {
                            if let Some(m) = selected_entry.as_ref() {
                                if m.is_active {
                                    error = Some(format!(
                                        "Cannot remove active model '{}'. Press s on another model first.",
                                        m.id
                                    ));
                                } else {
                                    edit_mode = EndpointModelEditMode::ConfirmRemove {
                                        model_id: m.id.clone(),
                                    };
                                    error = None;
                                }
                            }
                        }
                        KeyCode::Char('s') | KeyCode::Char('S') if is_plain_char(key) => {
                            if let Some(m) = selected_entry.clone() {
                                let target = format!("{endpoint_id}/{}", m.id);
                                let (code, _, err) = crate::provider_cmd::run_model(
                                    &self.workspace,
                                    &["model".into(), "use".into(), target.clone()],
                                );
                                if code == 0 {
                                    self.refresh_models();
                                    models =
                                        crate::provider_cmd::list_endpoint_models(&endpoint_id)
                                            .unwrap_or_default();
                                    error = None;
                                    let display = super::state::format_model_display_name(&m.id);
                                    self.request_model_switch(&target, Some(&display), cmd_tx);
                                } else {
                                    error =
                                        Some(crate::security::scrub_secrets_in_text(err.trim()));
                                }
                            }
                        }
                        _ => {}
                    },
                    EndpointModelEditMode::Add { ref mut input } => match key.code {
                        KeyCode::Esc => {
                            edit_mode = EndpointModelEditMode::None;
                            error = None;
                        }
                        KeyCode::Enter => {
                            let new_id = input.text().trim().to_string();
                            match crate::provider_cmd::add_model_to_endpoint(&endpoint_id, &new_id)
                            {
                                Ok(_) => {
                                    let verify_note = match crate::provider_cmd::verify_model_on_endpoint(
                                        &endpoint_id,
                                        &new_id,
                                    ) {
                                        Ok(true) => None,
                                        Ok(false) => Some(format!(
                                            "Added '{new_id}', but endpoint did not advertise it in discovery."
                                        )),
                                        Err(e) => Some(format!(
                                            "Added '{new_id}' (verification skipped: {})",
                                            crate::security::scrub_secrets_in_text(e.trim())
                                        )),
                                    };
                                    self.refresh_endpoints();
                                    self.refresh_models();
                                    models =
                                        crate::provider_cmd::list_endpoint_models(&endpoint_id)
                                            .unwrap_or_default();
                                    let visible_after = filter_endpoint_models(&models, &filter);
                                    cursor = visible_after
                                        .iter()
                                        .position(|m| m.id == new_id)
                                        .unwrap_or_else(|| {
                                            cursor.min(visible_after.len().saturating_sub(1))
                                        });
                                    edit_mode = EndpointModelEditMode::None;
                                    notice = verify_note;
                                    error = None;
                                }
                                Err(e) => {
                                    error = Some(e);
                                }
                            }
                        }
                        _ => {
                            if input.handle_key(key) {
                                error = None;
                            }
                        }
                    },
                    EndpointModelEditMode::Rename {
                        ref old_id,
                        ref mut input,
                    } => {
                        let old_owned = old_id.clone();
                        match key.code {
                            KeyCode::Esc => {
                                edit_mode = EndpointModelEditMode::None;
                                error = None;
                            }
                            KeyCode::Enter => {
                                match crate::provider_cmd::edit_model_in_endpoint(
                                    &endpoint_id,
                                    &old_owned,
                                    input.text(),
                                ) {
                                    Ok(_) => {
                                        self.refresh_endpoints();
                                        self.refresh_models();
                                        models =
                                            crate::provider_cmd::list_endpoint_models(&endpoint_id)
                                                .unwrap_or_default();
                                        let visible_after =
                                            filter_endpoint_models(&models, &filter);
                                        let renamed = input.text().trim();
                                        cursor = visible_after
                                            .iter()
                                            .position(|m| m.id == renamed)
                                            .unwrap_or_else(|| {
                                                cursor.min(visible_after.len().saturating_sub(1))
                                            });
                                        edit_mode = EndpointModelEditMode::None;
                                        error = None;
                                    }
                                    Err(e) => {
                                        error = Some(e);
                                    }
                                }
                            }
                            _ => {
                                if input.handle_key(key) {
                                    error = None;
                                }
                            }
                        }
                    }
                    EndpointModelEditMode::EditCaps {
                        ref model_id,
                        ref mut input,
                    } => {
                        let target = model_id.clone();
                        match key.code {
                            KeyCode::Esc => {
                                edit_mode = EndpointModelEditMode::None;
                                error = None;
                            }
                            KeyCode::Enter => {
                                match crate::provider_cmd::update_model_capabilities_in_endpoint(
                                    &endpoint_id,
                                    &target,
                                    input.text(),
                                ) {
                                    Ok(_) => {
                                        self.refresh_endpoints();
                                        self.refresh_models();
                                        models =
                                            crate::provider_cmd::list_endpoint_models(&endpoint_id)
                                                .unwrap_or_default();
                                        let visible_after =
                                            filter_endpoint_models(&models, &filter);
                                        cursor = visible_after
                                            .iter()
                                            .position(|m| m.id == target)
                                            .unwrap_or_else(|| {
                                                cursor.min(visible_after.len().saturating_sub(1))
                                            });
                                        edit_mode = EndpointModelEditMode::None;
                                        error = None;
                                    }
                                    Err(e) => {
                                        error = Some(e);
                                    }
                                }
                            }
                            _ => {
                                if input.handle_key(key) {
                                    error = None;
                                }
                            }
                        }
                    }
                    EndpointModelEditMode::EditContextWindow {
                        ref model_id,
                        ref mut input,
                    } => {
                        let target = model_id.clone();
                        match key.code {
                            KeyCode::Esc => {
                                edit_mode = EndpointModelEditMode::None;
                                error = None;
                            }
                            KeyCode::Enter => {
                                match crate::provider_cmd::update_model_context_window_in_endpoint(
                                    &endpoint_id,
                                    &target,
                                    input.text(),
                                ) {
                                    Ok(_) => {
                                        self.refresh_endpoints();
                                        self.refresh_models();
                                        models =
                                            crate::provider_cmd::list_endpoint_models(&endpoint_id)
                                                .unwrap_or_default();
                                        edit_mode = EndpointModelEditMode::None;
                                        error = None;
                                    }
                                    Err(e) => {
                                        error = Some(e);
                                    }
                                }
                            }
                            _ => {
                                if input.handle_key(key) {
                                    error = None;
                                }
                            }
                        }
                    }
                    EndpointModelEditMode::ConfirmRemove { ref model_id } => {
                        let target = model_id.clone();
                        match key.code {
                            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                                edit_mode = EndpointModelEditMode::None;
                                error = None;
                            }
                            KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                                match crate::provider_cmd::remove_model_from_endpoint(
                                    &endpoint_id,
                                    &target,
                                ) {
                                    Ok(()) => {
                                        self.refresh_endpoints();
                                        self.refresh_models();
                                        models =
                                            crate::provider_cmd::list_endpoint_models(&endpoint_id)
                                                .unwrap_or_default();
                                        let next_len =
                                            filter_endpoint_models(&models, &filter).len();
                                        cursor = cursor.min(next_len.saturating_sub(1));
                                        error = None;
                                    }
                                    Err(e) => {
                                        error = Some(e);
                                    }
                                }
                                edit_mode = EndpointModelEditMode::None;
                            }
                            _ => {}
                        }
                    }
                }
                *mode = EndpointModalMode::Models {
                    endpoint_id,
                    endpoint_name,
                    cursor,
                    models,
                    filter,
                    searching,
                    edit_mode,
                    notice,
                    error,
                };
                self.modal = OverlayModal::Endpoints(mode);
            }
            EndpointModalMode::ConfirmDelete { id, name } => match key.code {
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                    let cur = self
                        .available_endpoints
                        .iter()
                        .position(|e| e.id == id)
                        .unwrap_or(0);
                    self.modal =
                        OverlayModal::Endpoints(Box::new(EndpointModalMode::List { cursor: cur }));
                }
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                    let argv = vec!["provider".to_string(), "remove".to_string(), id.clone()];
                    let (code, out, err) = crate::provider_cmd::run_provider(&argv);
                    self.refresh_endpoints();
                    self.refresh_models();
                    if code == 0 {
                        let msg = out.trim();
                        self.push_item(
                            TranscriptKind::System,
                            if msg.is_empty() {
                                format!("Removed endpoint {id} ({name}).")
                            } else {
                                msg.to_string()
                            },
                        );
                    } else {
                        self.push_item(
                            TranscriptKind::Error,
                            format!("Failed to remove endpoint {id}: {}", err.trim()),
                        );
                    }
                    let max_cur = self.available_endpoints.len().saturating_sub(1);
                    self.modal = OverlayModal::Endpoints(Box::new(EndpointModalMode::List {
                        cursor: max_cur,
                    }));
                }
                _ => {}
            },
        }
    }

    fn handle_onboarding_key(&mut self, key: KeyEvent, cmd_tx: &mpsc::Sender<WorkerCmd>) {
        let OverlayModal::Onboarding(mut ob) = self.modal.clone() else {
            return;
        };
        match &mut ob.step {
            OnboardingStep::EnterUrl => match key.code {
                KeyCode::Esc => {
                    self.modal = OverlayModal::None;
                    return;
                }
                KeyCode::Enter => {
                    let url = ob.url_input.trim().to_string();
                    if url.is_empty() {
                        ob.error_banner = Some("Endpoint URL cannot be empty.".into());
                    } else {
                        ob.error_banner = None;
                        ob.saved_api_key = None;
                        ob.saved_api_key_env = None;
                        let display_url = crate::provider_cmd::validate_onboarding_url(&url)
                            .unwrap_or_else(|_| url.clone());
                        let _ = cmd_tx.send(WorkerCmd::OnboardProbe {
                            url: url.clone(),
                            api_key: None,
                            api_key_env: None,
                        });
                        ob.step = OnboardingStep::Probing { url: display_url };
                    }
                }
                _ => {
                    ob.edit_url_key(key);
                }
            },
            OnboardingStep::Probing { .. } | OnboardingStep::Saving => {
                if key.code == KeyCode::Esc {
                    self.modal = OverlayModal::None;
                    return;
                }
            }
            OnboardingStep::EnterAuth { url, .. } => {
                let target_url = url.clone();
                match key.code {
                    KeyCode::Esc => {
                        ob.error_banner = None;
                        ob.step = OnboardingStep::EnterUrl;
                    }
                    KeyCode::Enter => {
                        let trimmed = ob.auth_input.trim().to_string();
                        if trimmed.is_empty() {
                            ob.error_banner =
                                Some("Enter an API key or env:VAR_NAME to authenticate.".into());
                        } else {
                            let (api_key, api_key_env) =
                                if let Some(var) = trimmed.strip_prefix("env:") {
                                    let v = var.trim().to_string();
                                    if v.is_empty() {
                                        ob.error_banner = Some(
                                            "Environment variable name after env: cannot be empty."
                                                .into(),
                                        );
                                        self.modal = OverlayModal::Onboarding(ob);
                                        return;
                                    }
                                    (None, Some(v))
                                } else {
                                    (Some(trimmed), None)
                                };
                            ob.saved_api_key = api_key.clone();
                            ob.saved_api_key_env = api_key_env.clone();
                            ob.error_banner = None;
                            let _ = cmd_tx.send(WorkerCmd::OnboardProbe {
                                url: target_url.clone(),
                                api_key,
                                api_key_env,
                            });
                            ob.step = OnboardingStep::Probing { url: target_url };
                        }
                    }
                    _ => {
                        ob.edit_auth_key(key);
                    }
                }
            }
            OnboardingStep::SelectModel {
                url,
                protocol,
                endpoint_name,
                models,
                classified_models,
                cursor,
            } => match key.code {
                KeyCode::Esc => {
                    self.modal = OverlayModal::None;
                    return;
                }
                KeyCode::Up => {
                    *cursor = cursor.saturating_sub(1);
                    ob.error_banner = None;
                }
                KeyCode::Down => {
                    if *cursor + 1 < models.len() {
                        *cursor += 1;
                    }
                    ob.error_banner = None;
                }
                KeyCode::Char('y') | KeyCode::Char('c') if is_plain_char(key) => {
                    if let Some(row) = models.get(*cursor) {
                        let _ = super::clipboard::copy_to_clipboard(&row.id);
                        self.copy_toast = Some((format!("Copied {}", row.id), self.tick));
                    }
                }
                KeyCode::Enter => {
                    if let Some(row) = models.get(*cursor).cloned() {
                        if row.embed_only {
                            ob.error_banner = Some(format!(
                                "'{}' is embeddings-only and cannot be used as the primary chat model. Pick Auto Mode or a [chat] model.",
                                row.id
                            ));
                        } else {
                            let selected = if row.is_auto { None } else { Some(row.id) };
                            let _ = cmd_tx.send(WorkerCmd::OnboardSave {
                                url: url.clone(),
                                protocol: protocol.clone(),
                                name: endpoint_name.clone(),
                                classified_models: classified_models.clone(),
                                selected,
                                api_key: ob.saved_api_key.clone(),
                                api_key_env: ob.saved_api_key_env.clone(),
                            });
                            ob.error_banner = None;
                            ob.step = OnboardingStep::Saving;
                        }
                    }
                }
                _ => {}
            },
        }
        self.modal = OverlayModal::Onboarding(ob);
    }

    fn handle_model_picker_key(&mut self, key: KeyEvent, cmd_tx: &mpsc::Sender<WorkerCmd>) {
        let OverlayModal::ModelPicker { cursor, filter } = &self.modal else {
            return;
        };
        let mut cur = *cursor;
        let mut next_filter = filter.clone();

        match key.code {
            KeyCode::Esc => {
                if !next_filter.is_empty() {
                    next_filter.clear();
                    self.modal = OverlayModal::ModelPicker {
                        cursor: 0,
                        filter: next_filter,
                    };
                } else {
                    self.modal = OverlayModal::None;
                    self.modal_scroll = 0;
                }
            }
            KeyCode::Up => {
                cur = cur.saturating_sub(1);
                self.modal = OverlayModal::ModelPicker {
                    cursor: cur,
                    filter: next_filter,
                };
            }
            KeyCode::Down => {
                let n = self.model_picker_selectable_count(&next_filter);
                if cur + 1 < n {
                    cur += 1;
                }
                self.modal = OverlayModal::ModelPicker {
                    cursor: cur,
                    filter: next_filter,
                };
            }
            KeyCode::Tab => {
                self.show_technical_details = !self.show_technical_details;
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
                let rows = self.grouped_model_picker_rows(&next_filter);
                let matched = rows.into_iter().find(|r| match r {
                    ModelPickerRow::Model { selectable_idx, .. }
                    | ModelPickerRow::ManageModels { selectable_idx }
                    | ModelPickerRow::AddEndpoint { selectable_idx }
                    | ModelPickerRow::ManageEndpoints { selectable_idx } => *selectable_idx == cur,
                    _ => false,
                });
                match matched {
                    Some(ModelPickerRow::ManageModels { .. }) => {
                        self.open_models_manager_modal();
                    }
                    Some(ModelPickerRow::AddEndpoint { .. }) => {
                        self.modal = OverlayModal::Onboarding(TuiState::fresh_onboarding_state());
                    }
                    Some(ModelPickerRow::ManageEndpoints { .. }) => {
                        self.open_endpoints_modal();
                    }
                    Some(ModelPickerRow::Model { info, .. }) => {
                        let target = if !info.detail_id.is_empty() {
                            format!("{}/{}", info.detail_id, info.model)
                        } else if !info.provider.is_empty() {
                            format!("{}/{}", info.provider, info.model)
                        } else {
                            info.model.clone()
                        };
                        let display = super::state::format_model_display_name(&info.model);
                        self.modal = OverlayModal::None;
                        self.request_model_switch(&target, Some(&display), cmd_tx);
                    }
                    _ => {
                        self.modal = OverlayModal::Onboarding(TuiState::fresh_onboarding_state());
                    }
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
            self.open_model_picker(Some(cmd_tx));
            return;
        }
        if let Some(arg) = trimmed.strip_prefix("/model ").map(str::trim) {
            if arg.is_empty() {
                self.open_model_picker(Some(cmd_tx));
            } else {
                self.request_model_switch(arg, None, cmd_tx);
            }
            return;
        }
        if trimmed == "/onboard" {
            self.modal = OverlayModal::Onboarding(TuiState::fresh_onboarding_state());
            return;
        }
        if trimmed == "/logs" {
            self.logs_scroll = 0;
            self.modal = OverlayModal::Logs;
            return;
        }
        if trimmed == "/audit" {
            self.modal_scroll = 0;
            self.modal = OverlayModal::Audit;
            return;
        }
        if trimmed == "/policy" {
            self.modal_scroll = 0;
            self.modal = OverlayModal::Policy;
            return;
        }
        if trimmed == "/routing" {
            self.modal_scroll = 0;
            self.modal = OverlayModal::RoutingExplain;
            return;
        }
        if trimmed == "/mouse" || trimmed == "/mouse toggle" {
            self.toggle_mouse_capture();
            return;
        }
        if trimmed == "/mouse on" {
            self.set_mouse_capture(true);
            return;
        }
        if trimmed == "/mouse off" {
            self.set_mouse_capture(false);
            return;
        }
        if trimmed == "/sandbox" || trimmed == "/sandbox status" {
            let (active, label) = crate::agent::jobs::sandbox_status();
            let badge = if active { "sandbox" } else { "host" };
            self.push_item(
                TranscriptKind::System,
                format!("Shell mode: {badge} — {label}. Usage: /sandbox on|off|auto|reset"),
            );
            return;
        }
        if let Some(arg) = trimmed.strip_prefix("/sandbox ").map(str::trim) {
            let mode = match arg.to_ascii_lowercase().as_str() {
                "on" | "require" | "required" => {
                    Some(crate::agent::jobs::OsIsolationMode::Required)
                }
                "off" | "host" | "disable" | "disabled" => {
                    Some(crate::agent::jobs::OsIsolationMode::Disabled)
                }
                "auto" => Some(crate::agent::jobs::OsIsolationMode::Auto),
                "reset" => {
                    crate::agent::jobs::set_os_isolation_override(None);
                    let (_, label) = crate::agent::jobs::sandbox_status();
                    self.push_item(
                        TranscriptKind::System,
                        format!("Sandbox override cleared (using env): {label}"),
                    );
                    return;
                }
                _ => {
                    self.push_item(
                        TranscriptKind::System,
                        "Usage: /sandbox [status|on|off|auto|reset]",
                    );
                    return;
                }
            };
            crate::agent::jobs::set_os_isolation_override(mode);
            let (active, label) = crate::agent::jobs::sandbox_status();
            let badge = if active { "sandboxed" } else { "unconfined" };
            let msg = if mode == Some(crate::agent::jobs::OsIsolationMode::Required) && !active {
                format!("Shell remains {badge} — {label}")
            } else {
                format!("Shell mode set to {badge} — {label}")
            };
            self.push_item(TranscriptKind::System, msg);
            return;
        }
        if trimmed == "/copy" {
            if let Some(text) =
                super::clipboard::last_assistant_text(&self.transcript).map(str::to_string)
            {
                let _ = super::clipboard::copy_to_clipboard(&text);
                self.push_item(
                    TranscriptKind::System,
                    format!(
                        "Copied last assistant response ({} bytes) via OSC 52.",
                        text.len()
                    ),
                );
            } else {
                self.push_item(TranscriptKind::System, "No assistant response to copy.");
            }
            return;
        }
        if trimmed == "/copy code" {
            let found = super::clipboard::last_assistant_text(&self.transcript)
                .and_then(super::clipboard::extract_last_fenced_code_block);
            if let Some(code) = found {
                let _ = super::clipboard::copy_to_clipboard(&code);
                self.push_item(
                    TranscriptKind::System,
                    format!("Copied last code block ({} bytes) via OSC 52.", code.len()),
                );
            } else {
                self.push_item(
                    TranscriptKind::System,
                    "No fenced code block found in the last assistant response.",
                );
            }
            return;
        }
        if trimmed == "/queue clear" {
            let count = self.queued_prompts.len();
            self.queued_prompts.clear();
            self.dispatch_next_queued = false;
            self.push_item(
                TranscriptKind::System,
                if count == 0 {
                    "Prompt queue is already empty.".to_string()
                } else {
                    format!("Cleared {count} queued prompt(s).")
                },
            );
            return;
        }
        if trimmed == "/queue" {
            if self.queued_prompts.is_empty() {
                self.push_item(TranscriptKind::System, "Prompt queue is empty.");
            } else {
                let mut msg = format!("Queued prompts ({}):", self.queued_prompts.len());
                for (i, q) in self.queued_prompts.iter().enumerate() {
                    let preview: String = q.chars().take(60).collect();
                    msg.push_str(&format!("\n  {}. {preview}", i + 1));
                }
                msg.push_str("\nUse /queue clear to remove all queued prompts.");
                self.push_item(TranscriptKind::System, msg);
            }
            return;
        }
        if trimmed == "/endpoints" || trimmed == "/providers" {
            self.open_endpoints_modal();
            return;
        }
        if trimmed == "/doctor" {
            self.open_doctor_modal();
            return;
        }
        if trimmed == "/tasks" {
            self.active_inspector = ActiveInspector::Jobs;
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
            self.modal_scroll = 0;
            self.modal = OverlayModal::Integrations;
            let _ = cmd_tx.send(WorkerCmd::SyncIntegrations);
            return;
        }
        if trimmed == "/plan" {
            self.modal_scroll = 0;
            self.modal = OverlayModal::Plan;
            return;
        }
        if trimmed == "/details" {
            self.modal_scroll = 0;
            self.modal = OverlayModal::Details;
            return;
        }
        if trimmed == "/theme" {
            self.open_theme_picker();
            return;
        }
        if let Some(arg) = trimmed.strip_prefix("/theme ") {
            match TuiTheme::parse_name(arg) {
                Some(next) => {
                    self.theme = next;
                    self.push_item(TranscriptKind::System, format!("Theme: {}", next.label()));
                }
                None => {
                    self.push_item(
                        TranscriptKind::System,
                        "Usage: /theme [light|dark|indigo|aurora|paper|amber]",
                    );
                }
            }
            return;
        }
        if trimmed == "/export" || trimmed.starts_with("/export ") {
            let rest = trimmed.strip_prefix("/export").unwrap_or("").trim();
            let (as_json, custom_path) = if rest == "json" {
                (true, None)
            } else if let Some(after) = rest.strip_prefix("json ") {
                (true, Some(after.trim()))
            } else if rest.is_empty() {
                (false, None)
            } else {
                (false, Some(rest))
            };
            match self.export_transcript_to_file(as_json, custom_path) {
                Ok(path) => self.push_item(
                    TranscriptKind::System,
                    format!(
                        "Exported redacted session logs to {} ({} item(s)).",
                        path.display(),
                        self.transcript.len()
                    ),
                ),
                Err(e) => self.push_item(TranscriptKind::System, format!("Export failed: {e}")),
            }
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
                    self.push_user_prompt(trimmed.to_string(), None);
                    self.busy = true;
                    self.invalidate_transcript_layout();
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
                    | "/memory"
                    | "/commit"
                    | "/diff"
                    | "/skill"
                    | "/skills"
                    | "/mcp"
                    | "/lsp"
                    | "/plugins"
                    | "/jobs"
                    | "/kill-job"
                    | "/tasks"
                    | "/doctor"
                    | "/theme"
                    | "/onboard"
                    | "/endpoints"
                    | "/providers"
                    | "/export"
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
                "/compact"
                    | "/rewind"
                    | "/session"
                    | "/mode"
                    | "/commit"
                    | "/skill"
                    | "/allow-session"
            ) || (cmd_word == "/sessions" && trimmed != "/sessions")
                || is_custom_skill;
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
            self.queued_prompts.push_back(trimmed.to_string());
            let pos = self.queued_prompts.len();
            self.push_item(
                TranscriptKind::System,
                format!(
                    "Queued prompt #{pos} — will run when current turn finishes (/queue clear to clear)."
                ),
            );
            return;
        }
        self.push_user_prompt(trimmed.to_string(), None);
        self.busy = true;
        self.invalidate_transcript_layout();
        self.streaming_buf.clear();
        abort_flag.store(false, Ordering::SeqCst);
        let _ = cmd_tx.send(WorkerCmd::Prompt(trimmed.to_string()));
    }
}

#[cfg(test)]
mod session_identity_tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn temp_session_workspace() -> (PathBuf, SessionRow) {
        let workspace =
            std::env::temp_dir().join(format!("champ-tui-session-identity-{}", std::process::id()));
        let dir = workspace.join(".champ").join("sessions");
        let _ = fs::remove_dir_all(&workspace);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sess-delete.jsonl");
        fs::write(&path, "{\"kind\":\"header\",\"id\":\"sess-delete\"}\n").unwrap();
        let row = SessionRow {
            id: "sess-delete".into(),
            label: "sess-delete".into(),
            created_at: None,
            last_activity_at: 0,
            model: None,
            messages: 0,
            checkpoints: 0,
            preview: None,
            stale: false,
            path,
        };
        (workspace, row)
    }

    #[test]
    fn session_identity_tui_delete_requires_confirmation_and_cancel_preserves_file() {
        let (workspace, row) = temp_session_workspace();

        assert!(matches!(
            resolve_session_delete_confirmation(&workspace, &row, KeyCode::Char('k')),
            SessionDeleteConfirmation::Pending
        ));
        assert!(row.path.exists());

        assert!(matches!(
            resolve_session_delete_confirmation(&workspace, &row, KeyCode::Esc),
            SessionDeleteConfirmation::Cancelled
        ));
        assert!(row.path.exists());

        assert!(matches!(
            resolve_session_delete_confirmation(&workspace, &row, KeyCode::Enter),
            SessionDeleteConfirmation::Confirmed(Ok(()))
        ));
        assert!(!row.path.exists());
        let _ = fs::remove_dir_all(workspace);
    }
}

#[cfg(test)]
mod permission_mode_lock_tests {
    use super::*;

    #[tokio::test]
    async fn startup_locked_profile_cannot_be_changed_by_shift_tab() {
        let workspace =
            std::env::temp_dir().join(format!("champ-tui-mode-lock-{}", std::process::id()));
        let endpoint = crate::agent::llm::LlmEndpoint {
            id: "mode-lock-test".into(),
            name: "mode-lock-test".into(),
            kind: crate::agent::providers::ProviderKind::Ollama,
            base_url: "http://127.0.0.1:9".into(),
            model: "test".into(),
            api_key: None,
            capabilities: crate::agent::providers::detect_capabilities(
                crate::agent::providers::ProviderKind::Ollama,
                "test",
                None,
            ),
        };
        let ctx = crate::agent::AgentRuntimeContext::new(&workspace, endpoint, false, true).await;
        let mut state = TuiState::new(&workspace, &ctx, TuiTheme::Dark);
        state.effective_permission_profile = "autonomous".into();
        state.mode_label = "autonomous".into();
        state.mode_locked_reason = Some("--yes".into());

        let (tx, rx) = mpsc::channel();
        state.cycle_permission_mode(&tx);

        assert_eq!(state.mode_label, "autonomous");
        assert!(rx.try_recv().is_err());
        assert!(state
            .transcript
            .last()
            .is_some_and(|item| item.text.contains("Mode locked by --yes: autonomous.")));
    }

    #[tokio::test]
    async fn theme_picker_live_previews_commits_and_cancels() {
        let workspace =
            std::env::temp_dir().join(format!("champ-tui-theme-picker-{}", std::process::id()));
        let endpoint = crate::agent::llm::LlmEndpoint {
            id: "theme-picker-test".into(),
            name: "theme-picker-test".into(),
            kind: crate::agent::providers::ProviderKind::Ollama,
            base_url: "http://127.0.0.1:9".into(),
            model: "test".into(),
            api_key: None,
            capabilities: crate::agent::providers::detect_capabilities(
                crate::agent::providers::ProviderKind::Ollama,
                "test",
                None,
            ),
        };
        let ctx = crate::agent::AgentRuntimeContext::new(&workspace, endpoint, false, true).await;
        let mut state = TuiState::new(&workspace, &ctx, TuiTheme::Light);

        state.open_theme_picker();
        assert_eq!(state.theme, TuiTheme::Light);
        // Down previews immediately
        state.handle_theme_picker_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(state.theme, TuiTheme::Dark);
        state.handle_theme_picker_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(state.theme, TuiTheme::MidnightIndigo);
        // Esc restores previous theme
        state.handle_theme_picker_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(state.theme, TuiTheme::Light);
        assert_eq!(state.modal, OverlayModal::None);

        // Number jump + Enter commits
        state.open_theme_picker();
        state.handle_theme_picker_key(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::NONE));
        assert_eq!(state.theme, TuiTheme::Aurora);
        state.handle_theme_picker_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(state.theme, TuiTheme::Aurora);
        assert_eq!(state.modal, OverlayModal::None);
    }
}

impl TuiState {
    pub fn open_theme_picker(&mut self) {
        let cursor = TuiTheme::ALL
            .iter()
            .position(|&p| p == self.theme)
            .unwrap_or(0);
        self.modal = OverlayModal::ThemePicker {
            cursor,
            previous: self.theme,
        };
    }

    pub(crate) fn handle_theme_picker_key(&mut self, key: KeyEvent) {
        let OverlayModal::ThemePicker { cursor, previous } = self.modal else {
            return;
        };
        let n = TuiTheme::ALL.len();
        match key.code {
            KeyCode::Up | KeyCode::Char('k') | KeyCode::Char('K') => {
                let next = if cursor == 0 { n - 1 } else { cursor - 1 };
                self.theme = TuiTheme::ALL[next];
                self.modal = OverlayModal::ThemePicker {
                    cursor: next,
                    previous,
                };
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Char('J') => {
                let next = (cursor + 1) % n;
                self.theme = TuiTheme::ALL[next];
                self.modal = OverlayModal::ThemePicker {
                    cursor: next,
                    previous,
                };
            }
            KeyCode::Char(c) if ('1'..='6').contains(&c) => {
                let idx = (c as usize) - ('1' as usize);
                if idx < n {
                    self.theme = TuiTheme::ALL[idx];
                    self.modal = OverlayModal::ThemePicker {
                        cursor: idx,
                        previous,
                    };
                }
            }
            KeyCode::Enter => {
                self.modal = OverlayModal::None;
                self.push_item(
                    TranscriptKind::System,
                    format!("Theme: {}", self.theme.label()),
                );
            }
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q') => {
                self.theme = previous;
                self.modal = OverlayModal::None;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod double_esc_exit_tests {
    use super::*;
    use crate::agent::llm::LlmEndpoint;
    use crate::agent::providers::{detect_capabilities, ProviderKind};
    use crate::agent::AgentRuntimeContext;
    use std::time::Duration;

    fn build_chat_state(tag: &str) -> (TuiState, std::path::PathBuf) {
        let ws = std::env::temp_dir().join(format!("champ-double-esc-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let ep = LlmEndpoint {
            id: "ep".into(),
            name: "Ollama".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:11434".into(),
            model: "llama3.2".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
        };
        let ctx = crate::runtime::block_on(AgentRuntimeContext::new(&ws, ep, false, false));
        let mut st = TuiState::new(&ws, &ctx, TuiTheme::Dark);
        st.modal = OverlayModal::None;
        (st, ws)
    }

    #[test]
    fn double_esc_when_idle_arms_then_quits_within_window() {
        let (mut st, ws) = build_chat_state("idle");
        let (tx, rx) = mpsc::channel();
        let abort = Arc::new(AtomicBool::new(false));
        let esc = KeyEvent::from(KeyCode::Esc);

        // First Esc arms exit without quitting.
        st.handle_key(esc, &tx, &abort);
        assert!(!st.should_quit);
        assert!(st.last_esc_at.is_some());
        assert!(rx.try_recv().is_err());
        assert!(st
            .toasts
            .active()
            .is_some_and(|t| t.message.contains("Press Esc again to exit")));

        // Keyboard repeat does not satisfy double-Esc.
        let mut repeat_esc = KeyEvent::from(KeyCode::Esc);
        repeat_esc.kind = KeyEventKind::Repeat;
        st.handle_key(repeat_esc, &tx, &abort);
        assert!(!st.should_quit);

        // Second distinct Esc within window stops Champ CLI cleanly.
        st.handle_key(esc, &tx, &abort);
        assert!(st.should_quit);
        assert!(abort.load(Ordering::SeqCst));
        assert!(matches!(rx.try_recv(), Ok(WorkerCmd::Quit)));

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn double_esc_resets_on_timeout_other_key_or_overlay_dismissal() {
        let (mut st, ws) = build_chat_state("reset");
        let (tx, rx) = mpsc::channel();
        let abort = Arc::new(AtomicBool::new(false));
        let esc = KeyEvent::from(KeyCode::Esc);

        // 1. Expired window re-arms instead of quitting.
        st.last_esc_at = Some(Instant::now() - DOUBLE_ESC_EXIT_WINDOW - Duration::from_millis(50));
        st.handle_key(esc, &tx, &abort);
        assert!(!st.should_quit);
        assert!(st.last_esc_at.is_some());

        // 2. Intervening non-Esc key cancels the armed Esc timer.
        st.handle_key(KeyEvent::from(KeyCode::Char('a')), &tx, &abort);
        assert!(st.last_esc_at.is_none());
        st.handle_key(esc, &tx, &abort);
        assert!(!st.should_quit);

        // 3. Closing a modal or rail overlay never arms or triggers quit.
        st.modal = OverlayModal::Doctor;
        st.handle_key(esc, &tx, &abort);
        assert_eq!(st.modal, OverlayModal::None);
        assert!(!st.should_quit);
        assert!(st.last_esc_at.is_none());

        st.rail_overlay_open = true;
        st.handle_key(esc, &tx, &abort);
        assert!(!st.rail_overlay_open);
        assert!(!st.should_quit);
        assert!(st.last_esc_at.is_none());
        assert!(rx.try_recv().is_err());

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn double_esc_while_busy_aborts_turn_first_then_exits_on_second_press() {
        let (mut st, ws) = build_chat_state("busy");
        let (tx, rx) = mpsc::channel();
        let abort = Arc::new(AtomicBool::new(false));
        let esc = KeyEvent::from(KeyCode::Esc);

        st.busy = true;
        st.queued_prompts.push_back("follow-up".into());

        // First Esc interrupts the active turn and clears queued prompts without quitting yet.
        st.handle_key(esc, &tx, &abort);
        assert!(!st.should_quit);
        assert!(abort.load(Ordering::SeqCst));
        assert!(st.queued_prompts.is_empty());
        assert!(st.last_esc_at.is_some());
        assert!(rx.try_recv().is_err());

        // Second Esc within window exits Champ CLI cleanly.
        st.handle_key(esc, &tx, &abort);
        assert!(st.should_quit);
        assert!(matches!(rx.try_recv(), Ok(WorkerCmd::Quit)));

        let _ = std::fs::remove_dir_all(&ws);
    }
}
