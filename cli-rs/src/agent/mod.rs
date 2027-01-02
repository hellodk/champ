pub mod budget;
pub mod compaction;
pub mod contained_fs;
mod integrations;
pub mod jobs;
pub mod jsonl;
pub mod llm;
pub mod loop_guard;
pub mod output_buffer;
pub mod providers;
pub mod pty;
pub mod recovery;
pub mod runtime_lifecycle;
mod sandbox;
pub mod seatbelt;
pub mod subagents;
pub mod tool_lifecycle;
pub mod tool_preview;
pub mod tools;
pub mod turn_state;
pub mod verify;
pub mod wall_clock;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::SystemTime;

use serde_json::{json, Value};

use crate::args::Flags;
use crate::hooks::{run_lifecycle_hooks, run_session_hooks, HookEvent};
use crate::lsp_manager::LspManager;
use crate::mcp_client::McpManager;

pub const DEFAULT_SYSTEM_PROMPT: &str = "You are Champ, a security-conscious coding agent. For repository exploration, prefer repo_map (symbol/signature outline), repo_inventory, and read_files (batch reads, up to 25 files per call) rather than reading files one by one. In large files, run grep_search to find exact line numbers before calling read_file with start_line/end_line rather than scanning sequentially. For exploration, review, or root-cause investigations, follow 4 phases: (1) Scope key questions and track coverage with todo_write; (2) Map modules/manifests via repo_map and repo_inventory; (3) Gather targeted evidence via codebase_search, grep_search, LSP, and read_files citing file:line refs; (4) Summarize findings, unresolved questions, and verification. In read-only or review tasks, once you have read ~6-8 relevant files, stop exploring and deliver concrete findings with file:line references instead of continuing to call read_file. Use web_search and web_fetch for public web lookups (outside the OS shell sandbox); use run_terminal_cmd for builds, tests, git/runtime checks, and installed CLI tools (not in read-only mode). Make clean verified changes and do not exfiltrate secrets.";
const MAX_PARALLEL_READ_TOOLS: usize = 8;
const MAX_AUTO_VERIFY_ATTEMPTS: u32 = 3;

fn read_workspace_rule_file(workspace: &Path, path: &Path) -> Option<String> {
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        return None;
    }
    let canon = tools::resolve_in_workspace(workspace, &path.to_string_lossy()).ok()?;
    let text = std::fs::read_to_string(&canon).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn format_sandbox_note(status: &str, network_allowed: bool) -> String {
    if network_allowed {
        format!(
            "Environment: sandbox={status}, docker_socket=unmounted, network=enabled. Socketless CLI tools with outbound access work normally; host daemons (e.g. /var/run/docker.sock) remain inaccessible. Do not repeatedly probe unavailable sockets."
        )
    } else {
        format!(
            "Environment: sandbox={status}, docker_socket=unmounted, network=disabled (set CHAMP_ISOLATION_ALLOW_NETWORK=1 for registry or internet access). External/network CLI commands will fail until networking is enabled; do not repeatedly probe unavailable sockets or blocked endpoints."
        )
    }
}

/// Parse optional `globs:` frontmatter from a `.champ/rules/*.md` rule file.
/// Returns `(globs, body)`. Rules with empty `globs` apply globally to the workspace.
fn parse_rule_globs_frontmatter(raw: &str) -> (Vec<String>, &str) {
    let trimmed = raw.trim_start();
    if !trimmed.starts_with("---") {
        return (Vec::new(), raw.trim());
    }
    let after_open = &trimmed[3..];
    let Some(nl) = after_open.find('\n') else {
        return (Vec::new(), raw.trim());
    };
    let rest = &after_open[nl + 1..];
    let mut offset = 0usize;
    let mut globs = Vec::new();
    let mut in_globs_list = false;
    for line in rest.lines() {
        offset += line.len() + 1;
        let t = line.trim();
        if t == "---" {
            let body = rest.get(offset..).unwrap_or("").trim();
            return (globs, body);
        }
        if let Some(val) = t.strip_prefix("globs:") {
            let val = val.trim();
            if val.is_empty() {
                in_globs_list = true;
            } else {
                in_globs_list = false;
                for item in val.trim_start_matches('[').trim_end_matches(']').split(',') {
                    let clean = item.trim().trim_matches('"').trim_matches('\'');
                    if !clean.is_empty() {
                        globs.push(clean.to_string());
                    }
                }
            }
        } else if in_globs_list && t.starts_with('-') {
            let clean = t
                .trim_start_matches('-')
                .trim()
                .trim_matches('"')
                .trim_matches('\'');
            if !clean.is_empty() {
                globs.push(clean.to_string());
            }
        } else if !t.is_empty() {
            in_globs_list = false;
        }
    }
    (Vec::new(), raw.trim())
}

fn rule_glob_matches(pattern: &str, rel_path: &str) -> bool {
    let pat = pattern.trim().replace('\\', "/");
    let path = rel_path.trim().replace('\\', "/");
    let mut rx = String::from("^");
    let chars: Vec<char> = pat.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '*' && i + 1 < chars.len() && chars[i + 1] == '*' {
            rx.push_str(".*");
            i += 2;
            if i < chars.len() && chars[i] == '/' {
                i += 1;
            }
        } else if chars[i] == '*' {
            rx.push_str("[^/]*");
            i += 1;
        } else if chars[i] == '?' {
            rx.push_str("[^/]");
            i += 1;
        } else {
            rx.push_str(&regex::escape(&chars[i].to_string()));
            i += 1;
        }
    }
    rx.push('$');
    regex::Regex::new(&rx)
        .map(|re| re.is_match(&path))
        .unwrap_or(false)
}

/// Discover glob-scoped `.champ/rules/*.md` and nested subdirectory instruction files
/// matching `rel_path` (for lazy rule injection on read/edit).
pub fn load_scoped_rules_for_path(workspace: &Path, rel_path: &str) -> Vec<(String, String)> {
    let norm = rel_path
        .trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string();
    let mut found = Vec::new();
    let rules_dir = workspace.join(".champ").join("rules");
    if std::fs::symlink_metadata(&rules_dir).is_ok_and(|m| !m.file_type().is_symlink()) {
        if let Ok(entries) = std::fs::read_dir(&rules_dir) {
            let mut paths: Vec<PathBuf> = entries
                .filter_map(|e| e.ok().map(|x| x.path()))
                .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("md"))
                .collect();
            paths.sort();
            for p in paths {
                if let Some(raw) = read_workspace_rule_file(workspace, &p) {
                    let (globs, body) = parse_rule_globs_frontmatter(&raw);
                    if !globs.is_empty()
                        && globs.iter().any(|g| rule_glob_matches(g, &norm))
                        && !body.is_empty()
                    {
                        let name = p
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("rule.md")
                            .to_string();
                        let capped: String = body.chars().take(2_000).collect();
                        found.push((
                            format!("glob:{name}"),
                            format!("Scoped rule ({name}):\n{capped}"),
                        ));
                    }
                }
            }
        }
    }
    // Walk nested ancestor directories below workspace root for subdirectory AGENTS.md / CLAUDE.md.
    let mut dir = Path::new(&norm).parent();
    let mut subdirs = Vec::new();
    while let Some(d) = dir {
        let ds = d.to_string_lossy().replace('\\', "/");
        if ds.is_empty() || ds == "." {
            break;
        }
        subdirs.push(ds);
        dir = d.parent();
    }
    subdirs.reverse();
    for sd in subdirs {
        for fname in ["AGENTS.md", "CLAUDE.md"] {
            let candidate = workspace.join(&sd).join(fname);
            if let Some(trimmed) = read_workspace_rule_file(workspace, &candidate) {
                let capped: String = trimmed.chars().take(2_000).collect();
                found.push((
                    format!("subdir:{sd}/{fname}"),
                    format!("Subdirectory instructions ({sd}/{fname}):\n{capped}"),
                ));
            }
        }
    }
    found
}

pub fn build_system_prompt(workspace: &Path, base: Option<&str>) -> String {
    let mut parts = vec![base.unwrap_or(DEFAULT_SYSTEM_PROMPT).to_string()];
    if let Some(user_rules) = crate::config_cmd::read_user_rules() {
        let capped: String = user_rules.chars().take(4_000).collect();
        parts.push(format!(
            "User global rules (~/.champ/config.yaml):\n{capped}"
        ));
    }
    if let Some(memory_idx) = crate::memory_bank::format_prompt_index(workspace) {
        parts.push(memory_idx);
    }
    let agents_md = workspace.join("AGENTS.md");
    if let Some(trimmed) = read_workspace_rule_file(workspace, &agents_md) {
        let capped: String = trimmed.chars().take(6_000).collect();
        parts.push(format!("Workspace AGENTS.md instructions:\n{capped}"));
    }
    let claude_md = workspace.join("CLAUDE.md");
    if let Some(trimmed) = read_workspace_rule_file(workspace, &claude_md) {
        let capped: String = trimmed.chars().take(2_500).collect();
        parts.push(format!("Workspace CLAUDE.md instructions:\n{capped}"));
    }
    let cursorrules = workspace.join(".cursorrules");
    if let Some(trimmed) = read_workspace_rule_file(workspace, &cursorrules) {
        let capped: String = trimmed.chars().take(2_500).collect();
        parts.push(format!("Workspace .cursorrules:\n{capped}"));
    }
    let rules_dir = workspace.join(".champ").join("rules");
    if std::fs::symlink_metadata(&rules_dir).is_ok_and(|m| !m.file_type().is_symlink()) {
        if let Ok(entries) = std::fs::read_dir(&rules_dir) {
            let mut paths: Vec<PathBuf> = entries
                .filter_map(|e| e.ok().map(|x| x.path()))
                .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("md"))
                .collect();
            paths.sort();
            let mut budget = 4_000usize;
            for p in paths {
                if budget == 0 {
                    break;
                }
                if let Some(trimmed) = read_workspace_rule_file(workspace, &p) {
                    let (globs, body) = parse_rule_globs_frontmatter(&trimmed);
                    // Glob-scoped rules are injected lazily when matching files are read/edited.
                    if !globs.is_empty() || body.is_empty() {
                        continue;
                    }
                    let take = budget.min(body.chars().count());
                    let slice: String = body.chars().take(take).collect();
                    budget = budget.saturating_sub(take);
                    let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("rule.md");
                    parts.push(format!("Rule ({name}):\n{slice}"));
                }
            }
        }
    }
    let iso = jobs::current_shell_isolation_info();
    if iso.sandboxed {
        parts.push(format_sandbox_note(&iso.status, iso.network_allowed));
    }
    parts.join("\n\n")
}

#[derive(Default)]
pub struct ThinkingTagRouter {
    in_think: bool,
    pending: String,
}

impl ThinkingTagRouter {
    pub fn push(&mut self, chunk: &str) -> (String, String) {
        self.pending.push_str(chunk);
        let mut visible = String::new();
        let mut reasoning = String::new();
        loop {
            if self.in_think {
                if let Some(end) = self.pending.find("</think>") {
                    reasoning.push_str(&self.pending[..end]);
                    self.pending.drain(..end + "</think>".len());
                    self.in_think = false;
                    continue;
                }
                let keep = self.pending.len().min("</think>".len().saturating_sub(1));
                let flush_len =
                    floor_char_boundary(&self.pending, self.pending.len().saturating_sub(keep));
                if flush_len > 0 {
                    reasoning.push_str(&self.pending[..flush_len]);
                    self.pending.drain(..flush_len);
                }
                break;
            } else if let Some(start) = self.pending.find("<think>") {
                visible.push_str(&self.pending[..start]);
                self.pending.drain(..start + "<think>".len());
                self.in_think = true;
            } else {
                let keep = self.pending.len().min("<think>".len().saturating_sub(1));
                let flush_len =
                    floor_char_boundary(&self.pending, self.pending.len().saturating_sub(keep));
                if flush_len > 0 {
                    visible.push_str(&self.pending[..flush_len]);
                    self.pending.drain(..flush_len);
                }
                break;
            }
        }
        (visible, reasoning)
    }

    pub fn finish(&mut self) -> (String, String) {
        let rest = std::mem::take(&mut self.pending);
        if self.in_think {
            self.in_think = false;
            (String::new(), rest)
        } else {
            (rest, String::new())
        }
    }
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

pub fn strip_thinking_tags(text: &str) -> String {
    let mut router = ThinkingTagRouter::default();
    let (mut vis, _) = router.push(text);
    let (tail, _) = router.finish();
    vis.push_str(&tail);
    vis.trim().to_string()
}

#[allow(clippy::type_complexity)]
#[derive(Default)]
pub struct TurnHooks {
    pub on_text: Option<Box<dyn FnMut(&str) + Send>>,
    pub on_reasoning: Option<Box<dyn FnMut(&str) + Send>>,
    pub on_tool_start: Option<Box<dyn FnMut(&str, &str, &Value) + Send>>,
    pub on_tool_output: Option<Arc<dyn Fn(&str, &str, &str) + Send + Sync>>,
    pub on_tool_result: Option<Box<dyn FnMut(&str, &str, bool, &str) + Send>>,
    pub on_delegated_agent: Option<
        Box<
            dyn FnMut(&str, &str, &str, crate::agent::runtime_lifecycle::DelegatedAgentEvent)
                + Send,
        >,
    >,
    pub on_plan: Option<Box<dyn FnMut(&[tools::TodoItem]) + Send>>,
    pub on_ask_user: Option<Box<dyn FnMut(&str, &[String]) -> Option<String> + Send>>,
    pub approve: Option<Box<dyn FnMut(&tool_preview::ApprovalRequest) -> bool + Send>>,
    pub take_pending_model_switch: Option<Box<dyn FnMut() -> Option<String> + Send>>,
    pub on_model_switched: Option<Box<dyn FnMut(Result<&llm::LlmEndpoint, &str>) + Send>>,
    pub take_steering_messages: Option<Box<dyn FnMut() -> Vec<String> + Send>>,
    pub abort: Option<Arc<AtomicBool>>,
    pub cancel: Option<crate::cancel::CancelHandle>,
}

impl TurnHooks {
    pub fn is_cancelled(&self) -> bool {
        self.cancel.as_ref().is_some_and(|c| c.is_cancelled())
            || self
                .abort
                .as_ref()
                .is_some_and(|f| f.load(Ordering::SeqCst))
    }

    pub fn effective_cancel(&self) -> Option<crate::cancel::CancelHandle> {
        if let Some(ref c) = self.cancel {
            Some(c.clone())
        } else {
            self.abort
                .as_ref()
                .map(|a| crate::cancel::CancelHandle::from_legacy(Some(Arc::clone(a))))
        }
    }
}

fn advance_turn_phase(
    sm: &mut turn_state::TurnStateMachine,
    next: turn_state::TurnPhase,
) -> Result<(), String> {
    sm.transition(next).map_err(|err| {
        crate::diag_log::log_error("turn_state", &err);
        format!("turn-state lifecycle violation: {err}")
    })
}

fn find_tool_spec<'a>(specs: &'a [Value], name: &str) -> Option<&'a Value> {
    specs.iter().find(|spec| {
        spec.get("function")
            .and_then(|f| f.get("name"))
            .and_then(|n| n.as_str())
            == Some(name)
    })
}

pub struct AgentRuntimeContext {
    pub workspace: PathBuf,
    pub ssh_target: Option<crate::remote_ssh::SshTarget>,
    pub endpoint: llm::LlmEndpoint,
    pub mcp: McpManager,
    pub lsp: LspManager,
    pub read_only: bool,
    pub auto_approve: bool,
    pub permission_profile: crate::policy_cmd::PermissionProfile,
    pub subagent_depth: u8,
    pub system_prompt: String,
    pub allowed_tools: Option<Vec<String>>,
    pub allowed_write_paths: Option<Vec<String>>,
    pub pending_edits: Vec<crate::review_cmd::PendingEdit>,
    pub pending_images: Vec<crate::multimodal::ImageAttachment>,
    pub session_policy_rules: Vec<crate::policy_cmd::PolicyRule>,
    pub files_read: HashMap<String, Option<SystemTime>>,
    pub loaded_scoped_rules: std::collections::HashSet<String>,
    pub proactive_compact_ratio: f64,
    pub plan_items: Vec<tools::TodoItem>,
    pub last_file_checkpoint_id: Option<String>,
    pub last_turn_edited_paths: Vec<String>,
    pub last_turn_pre_dirty: std::collections::HashSet<String>,
    pub last_turn_task: String,
    pub messages: Vec<Value>,
    pub session_id: Option<String>,
    pub last_usage: Option<llm::TokenUsage>,
    pub cumulative_usage: llm::TokenUsage,
    pub token_calibration: compaction::TokenCalibration,
    pub job_owner_id: String,
    pub pending_approvals: tool_lifecycle::PendingApprovalTracker,
    pub run_budget: Option<budget::RunBudget>,
    pub last_stop_reason: Option<budget::StopReason>,
    pub last_budget_usage: Option<budget::BudgetUsage>,
    /// When set, permission mode cannot be changed (RPC, REPL, or TUI).
    pub mode_lock_reason: Option<String>,
    pub pending_child_budget_usages: Vec<budget::BudgetUsage>,
}

static AGENT_JOB_OWNER_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn next_job_owner_id() -> String {
    let seq = AGENT_JOB_OWNER_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    format!("agent-{}-{seq}", std::process::id())
}

impl AgentRuntimeContext {
    pub async fn new(
        workspace: &Path,
        mut endpoint: llm::LlmEndpoint,
        read_only: bool,
        auto_approve: bool,
    ) -> Self {
        if matches!(
            endpoint.kind,
            llm::ProviderKind::Ollama
                | llm::ProviderKind::Vllm
                | llm::ProviderKind::LlamaCpp
                | llm::ProviderKind::OpenAiCompatible
        ) {
            if let Some(probed_ctx) = providers::probe_effective_context_window(&endpoint).await {
                endpoint.capabilities.context_window = probed_ctx;
            }
        }
        let mcp = McpManager::connect_workspace_async(workspace).await;
        let lsp = LspManager::new(workspace);
        let mut sys_prompt = build_system_prompt(workspace, None);
        if read_only {
            sys_prompt.push_str(
                "\nMode: read-only. Do not call run_terminal_cmd or write/edit tools; use repo_map, repo_inventory, file_search, grep_search, codebase_search, and read_file(start_line/end_line) / read_files.",
            );
        }
        if let Ok(repo_map) = tools::build_repo_map_with_budget(
            workspace,
            ".",
            60,
            1_500,
            &[],
            read_only,
            auto_approve,
            tools::TraversalBudget::startup_repo_map(),
        ) {
            if !repo_map.starts_with("No indexed symbol declarations found") {
                sys_prompt.push_str("\n\n[Workspace repository map]\n");
                sys_prompt.push_str(repo_map.trim());
            }
        }
        if endpoint.capabilities.context_window > 32_768 {
            if let Some(catalog) = crate::skills::format_compact_skill_catalog(workspace, false) {
                sys_prompt.push_str("\n\n");
                sys_prompt.push_str(&catalog);
            }
        }
        let messages = vec![json!({
            "role": "system",
            "content": sys_prompt
        })];
        Self {
            workspace: workspace.to_path_buf(),
            ssh_target: None,
            endpoint,
            mcp,
            lsp,
            read_only,
            auto_approve,
            permission_profile: if read_only {
                crate::policy_cmd::PermissionProfile::ReadOnly
            } else if auto_approve {
                crate::policy_cmd::PermissionProfile::Autonomous
            } else {
                crate::policy_cmd::PermissionProfile::Supervised
            },
            subagent_depth: 0,
            system_prompt: sys_prompt,
            allowed_tools: None,
            allowed_write_paths: None,
            pending_edits: Vec::new(),
            pending_images: Vec::new(),
            session_policy_rules: Vec::new(),
            files_read: HashMap::new(),
            loaded_scoped_rules: std::collections::HashSet::new(),
            proactive_compact_ratio: compaction::compaction_ratio(),
            plan_items: Vec::new(),
            last_file_checkpoint_id: None,
            last_turn_edited_paths: Vec::new(),
            last_turn_pre_dirty: std::collections::HashSet::new(),
            last_turn_task: String::new(),
            messages,
            session_id: None,
            last_usage: None,
            cumulative_usage: llm::TokenUsage::default(),
            token_calibration: compaction::TokenCalibration::default(),
            job_owner_id: next_job_owner_id(),
            pending_approvals: tool_lifecycle::PendingApprovalTracker::new(),
            run_budget: None,
            last_stop_reason: None,
            last_budget_usage: None,
            mode_lock_reason: None,
            pending_child_budget_usages: Vec::new(),
        }
    }

    pub fn allow_tool_for_session(&mut self, tool: &str) {
        if !self
            .session_policy_rules
            .iter()
            .any(|r| r.kind == "tool" && r.target == tool && r.decision == "ALLOW")
        {
            self.session_policy_rules
                .push(crate::policy_cmd::allow_tool_for_session_rule(tool));
        }
    }

    pub fn allow_shell_prefix_for_session(
        &mut self,
        command: &str,
    ) -> Option<crate::policy_cmd::PolicyRule> {
        let rule = crate::policy_cmd::allow_shell_prefix_for_session_rule(command)?;
        if !self
            .session_policy_rules
            .iter()
            .any(|r| r.kind == "shell" && r.target == rule.target && r.decision == "ALLOW")
        {
            self.session_policy_rules.push(rule.clone());
        }
        Some(rule)
    }

    pub fn rewind_last_turn(&mut self, cp_id: Option<&str>) -> Result<Vec<String>, String> {
        let sid = self
            .session_id
            .clone()
            .ok_or_else(|| "no active session id to rewind".to_string())?;
        let (restored, keep_turns) =
            restore_and_consume_file_checkpoint(&self.workspace, &sid, cp_id)?;
        let remaining =
            crate::session_log::load_file_checkpoints(&self.workspace, &sid).unwrap_or_default();
        self.last_file_checkpoint_id = remaining.last().map(|r| r.id.clone());
        self.pending_edits.clear();
        self.files_read.clear();
        if keep_turns > 0 {
            truncate_messages_to_user_turns(&mut self.messages, keep_turns);
            crate::session_log::truncate_session_to_turn_count(&self.workspace, &sid, keep_turns)?;
        } else if let Some(last_user) = self
            .messages
            .iter()
            .rposition(|m| m.get("role").and_then(|v| v.as_str()) == Some("user"))
        {
            let legacy_keep = self.messages[..last_user]
                .iter()
                .filter(|m| m.get("role").and_then(|v| v.as_str()) == Some("user"))
                .count();
            self.messages.truncate(last_user);
            crate::session_log::truncate_session_to_turn_count(
                &self.workspace,
                &sid,
                legacy_keep,
            )?;
        }
        Ok(restored)
    }

    pub fn with_subagent_depth(mut self, depth: u8) -> Self {
        self.subagent_depth = depth;
        self
    }

    pub fn with_allowed_write_paths(mut self, paths: Vec<String>) -> Self {
        self.allowed_write_paths = Some(paths);
        self
    }

    pub fn with_system_prompt(mut self, prompt: String) -> Self {
        self.system_prompt = prompt.clone();
        self.sync_canonical_system_message();
        self
    }

    /// Ensure `self.messages[0]` is the single canonical `role: "system"` message
    /// matching `self.system_prompt`.
    fn sync_canonical_system_message(&mut self) {
        if let Some(first) = self.messages.first_mut() {
            if first.get("role").and_then(|v| v.as_str()) == Some("system") {
                first["content"] = Value::String(self.system_prompt.clone());
                return;
            }
        }
        self.messages.insert(
            0,
            json!({
                "role": "system",
                "content": self.system_prompt
            }),
        );
    }

    /// Append a canonical instruction section into the single leading system message
    /// at index 0. Never appends a mid-conversation `role: "system"` message.
    pub fn append_system_instruction(&mut self, section: &str) {
        let trimmed = section.trim();
        if trimmed.is_empty() {
            return;
        }
        if !self.system_prompt.contains(trimmed) {
            if !self.system_prompt.is_empty() {
                self.system_prompt.push_str("\n\n");
            }
            self.system_prompt.push_str(trimmed);
        }
        self.sync_canonical_system_message();
    }

    /// Activate a skill by applying its tool allowlist (if any), enforcing read-only mode
    /// if declared, and merging its rendered instructions into the canonical system message.
    pub fn activate_skill(&mut self, skill: &crate::skills::Skill) {
        self.activate_skill_with_input(skill, None);
    }

    pub fn activate_skill_with_input(
        &mut self,
        skill: &crate::skills::Skill,
        user_input: Option<&str>,
    ) {
        if !skill.allowed_tools.is_empty() {
            self.allowed_tools = Some(skill.allowed_tools.clone());
        }
        if skill.is_read_only_mode() {
            self.read_only = true;
        }
        let body = skill.render_body(user_input);
        self.append_system_instruction(&format!("Active skill /{}:\n{}", skill.name, body));
    }

    pub fn load_session(&mut self, session_id: &str) -> Result<usize, String> {
        if !crate::session::is_valid_session_id(session_id) {
            return Err(format!("invalid session id: {session_id}"));
        }
        let replay = crate::session::load_session_replay(&self.workspace, session_id)?;
        self.apply_session_replay(session_id, replay)
    }

    pub fn load_session_from_path(
        &mut self,
        session_id: &str,
        path: &Path,
    ) -> Result<usize, String> {
        if !crate::session::is_valid_session_id(session_id) {
            return Err(format!("invalid session id: {session_id}"));
        }
        let replay =
            crate::session::load_session_replay_from_path(&self.workspace, session_id, path)?;
        self.apply_session_replay(session_id, replay)
    }

    fn apply_session_replay(
        &mut self,
        session_id: &str,
        replay: crate::session::SessionReplay,
    ) -> Result<usize, String> {
        let count = replay.messages.len();
        self.messages = vec![json!({
            "role": "system",
            "content": self.system_prompt
        })];
        if let Some(ctx) = replay.resume_system {
            let trimmed = ctx.trim();
            if !trimmed.is_empty() {
                self.messages.push(json!({
                    "role": "user",
                    "content": format!("[Session resume context]\n{trimmed}")
                }));
            }
        }
        self.messages.extend(replay.messages);
        let _recovery = recovery::repair_interrupted_tool_calls(&mut self.messages);
        let norm_report = recovery::normalize_transcript_messages_in_place(&mut self.messages);
        if norm_report.modified() {
            crate::diag_log::log_warn(
                "transcript_recovery",
                &format!(
                    "repaired resumed session {session_id}: merged={} demoted={}",
                    norm_report.merged_leading_system_messages,
                    norm_report.demoted_mid_conversation_system_messages
                ),
            );
        }
        self.session_id = Some(session_id.to_string());
        self.plan_items.clear();
        self.pending_edits.clear();
        self.files_read.clear();
        self.last_file_checkpoint_id = None;
        self.last_turn_edited_paths.clear();
        self.allowed_tools = None;
        self.pending_approvals.clear();
        Ok(count)
    }

    pub async fn refresh_runtime_context_window(&mut self) -> Option<usize> {
        let probed = providers::probe_effective_context_window(&self.endpoint).await?;
        self.endpoint.capabilities.context_window = probed;
        Some(probed)
    }

    pub fn switch_model(&mut self, target: &str) -> Result<llm::LlmEndpoint, String> {
        let next = llm::switch_endpoint_model(&self.endpoint, target)?;
        self.endpoint = next.clone();
        self.token_calibration = compaction::TokenCalibration::default();
        let repair_report = recovery::repair_interrupted_tool_calls(&mut self.messages);
        if repair_report.synthesized_tool_results > 0 {
            crate::diag_log::log_warn(
                "transcript_recovery",
                &format!(
                    "repaired {} interrupted tool call(s) on model switch",
                    repair_report.synthesized_tool_results
                ),
            );
        }
        let norm_report = recovery::normalize_transcript_messages_in_place(&mut self.messages);
        if norm_report.modified() {
            crate::diag_log::log_warn(
                "transcript_recovery",
                &format!(
                    "normalized conversation on model switch: merged={} demoted={}",
                    norm_report.merged_leading_system_messages,
                    norm_report.demoted_mid_conversation_system_messages
                ),
            );
        }
        crate::audit_log::record_tool(
            &self.workspace,
            "model_switch",
            "ALLOW",
            "ok",
            Some(&format!("{}/{}", next.kind.as_str(), next.model)),
        );
        Ok(next)
    }

    pub fn set_permission_profile(&mut self, profile: &str) -> Result<(), String> {
        if let Some(reason) = self.mode_lock_reason.as_deref() {
            return Err(format!(
                "permission profile locked by {reason} (current: {})",
                self.permission_profile.as_str()
            ));
        }
        match profile {
            "read-only" => {
                self.read_only = true;
                self.auto_approve = false;
                self.permission_profile = crate::policy_cmd::PermissionProfile::ReadOnly;
                Ok(())
            }
            "supervised" => {
                self.read_only = false;
                self.auto_approve = false;
                self.permission_profile = crate::policy_cmd::PermissionProfile::Supervised;
                Ok(())
            }
            "autonomous" => {
                self.read_only = false;
                self.auto_approve = true;
                self.permission_profile = crate::policy_cmd::PermissionProfile::Autonomous;
                Ok(())
            }
            other => Err(format!("unknown permission profile: {other}")),
        }
    }

    pub async fn compact(&mut self, force: bool) -> compaction::CompactionReport {
        compaction::compact_messages_calibrated(
            &self.endpoint,
            &mut self.messages,
            Some(&self.workspace),
            self.session_id.as_deref(),
            force,
            self.proactive_compact_ratio,
            self.token_calibration.chars_per_token,
            None,
        )
        .await
    }

    /// Proactive two-stage compaction accounting for serialized tool-schema tokens
    /// and reserved `max_output_tokens`:
    /// 1. Stage 1 (Observation Masking): clears bulky old tool outputs (preserving spill
    ///    pointers and the recent tail) before triggering lossy LLM summarization.
    /// 2. Stage 2 (Structured Handoff Summary): summarizes dropped messages only if still
    ///    above budget (or when `force` is requested), followed by tool output shrinking if needed.
    pub async fn compact_with_tools(
        &mut self,
        tools: &[Value],
        force: bool,
        abort: Option<&std::sync::atomic::AtomicBool>,
    ) -> compaction::CompactionReport {
        let cpt = self.token_calibration.chars_per_token;
        let tools_tokens = compaction::estimate_tools_tokens(tools, cpt);
        let cw = self.endpoint.capabilities.context_window;
        let max_out = self.endpoint.capabilities.max_output_tokens;
        let before = compaction::estimate_messages_tokens_calibrated(&self.messages, cpt);
        if !force
            && !compaction::needs_compaction_with_reserve(
                &self.messages,
                tools_tokens,
                cw,
                max_out,
                self.proactive_compact_ratio,
                cpt,
            )
        {
            return compaction::CompactionReport {
                compacted: false,
                dropped_count: 0,
                tokens_before: before,
                tokens_after: before,
                summary: String::new(),
            };
        }

        let budget = compaction::effective_input_budget(cw, max_out, self.proactive_compact_ratio);
        let msg_budget = budget.saturating_sub(tools_tokens);

        // Stage 1: Observation masking before lossy LLM summarization.
        let (masked_count, reclaimed) =
            compaction::mask_old_tool_observations(&mut self.messages, msg_budget, cpt, 6);
        if !force && reclaimed > 0 {
            let after_mask = compaction::estimate_messages_tokens_calibrated(&self.messages, cpt);
            if after_mask <= msg_budget {
                return compaction::CompactionReport {
                    compacted: true,
                    dropped_count: 0,
                    tokens_before: before,
                    tokens_after: after_mask,
                    summary: format!(
                        "Masked {masked_count} old tool observation(s), reclaiming ~{reclaimed} tokens without losing conversation history."
                    ),
                };
            }
        }

        // Stage 2: Structured handoff summarization.
        let mut report = compaction::compact_messages_calibrated(
            &self.endpoint,
            &mut self.messages,
            Some(&self.workspace),
            self.session_id.as_deref(),
            force,
            self.proactive_compact_ratio,
            cpt,
            abort,
        )
        .await;
        if reclaimed > 0 {
            report.tokens_before = before;
            report.compacted = true;
        }

        let after_compact = compaction::estimate_messages_tokens_calibrated(&self.messages, cpt);
        if after_compact > msg_budget {
            let saved =
                compaction::shrink_oversized_tool_outputs(&mut self.messages, msg_budget, cpt);
            if saved > 0 {
                report.compacted = true;
                report.tokens_after =
                    compaction::estimate_messages_tokens_calibrated(&self.messages, cpt);
            }
        }
        report
    }

    pub fn reset_conversation(&mut self) {
        self.messages = vec![json!({
            "role": "system",
            "content": self.system_prompt
        })];
        self.plan_items.clear();
        self.pending_edits.clear();
        self.files_read.clear();
        self.last_file_checkpoint_id = None;
        self.last_turn_edited_paths.clear();
        self.allowed_tools = None;
        self.pending_approvals.clear();
    }

    pub fn tool_specs(&self) -> Vec<Value> {
        let mut specs = tools::tool_specs(self.read_only, Some(&self.mcp));
        let has_jira = integrations::is_jira_configured();
        let has_confluence = integrations::is_confluence_configured();
        specs.retain(|t| {
            let name = t
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str())
                .unwrap_or("");
            match name {
                "jira_search" => has_jira,
                "confluence_search" => has_confluence,
                _ => true,
            }
        });
        if self.lsp.has_applicable_servers() {
            specs.extend(LspManager::tool_specs());
        }
        specs.extend(crate::plugins::custom_tool_specs(
            &self.workspace,
            self.read_only,
        ));
        if self.subagent_depth < subagents::MAX_SUBAGENT_DEPTH {
            specs.push(subagents::subagent_tool_spec());
        }
        // Keep the tool palette compact for smaller-context local models (<= 32k tokens)
        // unless explicitly overridden by `allowed_tools`.
        if self.allowed_tools.is_none() && self.endpoint.capabilities.context_window <= 32_768 {
            specs.retain(|t| {
                let name = t
                    .get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(|n| n.as_str())
                    .unwrap_or("");
                !matches!(
                    name,
                    "architecture_overview"
                        | "trivy_summarize"
                        | "lsp_completion"
                        | "lsp_code_actions"
                        | "lsp_format"
                        | "lsp_hover"
                        | "lsp_rename"
                        | "lsp_workspace_symbols"
                )
            });
        }
        if let Some(ref allowed) = self.allowed_tools {
            if !allowed.is_empty() {
                specs.retain(|t| {
                    let name = t
                        .get("function")
                        .and_then(|f| f.get("name"))
                        .and_then(|n| n.as_str())
                        .unwrap_or("");
                    allowed.iter().any(|a| a == name)
                });
            }
        }
        specs
    }

    pub async fn shutdown(&mut self) {
        self.pending_approvals.clear();
        crate::agent::jobs::JobManager::global().kill_owner(&self.job_owner_id);
        self.mcp.shutdown().await;
        self.lsp.shutdown().await;
    }
}

fn validate_explicit_endpoint_id(endpoint_id: &str) -> Result<(), String> {
    let trimmed = endpoint_id.trim();
    if trimmed.is_empty() {
        return Err("endpoint cannot be empty".into());
    }
    let reg =
        crate::config_cmd::read_providers_document().unwrap_or_else(|_| serde_json::json!({}));
    let exists = reg
        .get("endpoints")
        .and_then(|v| v.as_array())
        .is_some_and(|arr| {
            arr.iter().any(|e| {
                e.get("id").and_then(|v| v.as_str()) == Some(trimmed)
                    || e.get("name")
                        .and_then(|v| v.as_str())
                        .is_some_and(|n| n.eq_ignore_ascii_case(trimmed))
            })
        });
    if !exists {
        return Err(format!("unknown endpoint \"{trimmed}\""));
    }
    Ok(())
}

pub fn resolve_flags_endpoint(flags: &Flags) -> crate::error::ChampResult<llm::LlmEndpoint> {
    if let Some(ref ep_id) = flags.endpoint {
        validate_explicit_endpoint_id(ep_id).map_err(crate::error::ChampError::from_message)?;
    }
    let ws = (!flags.cwd.trim().is_empty()).then(|| Path::new(&flags.cwd));
    let provider_or_endpoint = flags.endpoint.as_deref().or(flags.provider.as_deref());
    providers::resolve_endpoint_with_workspace(
        ws,
        "coding",
        provider_or_endpoint,
        flags.model.as_deref(),
        flags.base_url.as_deref(),
        flags.api_key.as_deref(),
    )
    .map_err(crate::error::ChampError::config)
}

pub fn resolve_flags_endpoint_in_workspace(
    workspace: &Path,
    flags: &Flags,
) -> crate::error::ChampResult<llm::LlmEndpoint> {
    if let Some(ref ep_id) = flags.endpoint {
        validate_explicit_endpoint_id(ep_id).map_err(crate::error::ChampError::from_message)?;
    }
    let provider_or_endpoint = flags.endpoint.as_deref().or(flags.provider.as_deref());
    providers::resolve_endpoint_with_workspace(
        Some(workspace),
        "coding",
        provider_or_endpoint,
        flags.model.as_deref(),
        flags.base_url.as_deref(),
        flags.api_key.as_deref(),
    )
    .map_err(crate::error::ChampError::config)
}

pub async fn run_from_flags(workspace: &Path, flags: &Flags, task: &str) -> i32 {
    if flags.commit && permission_read_only(flags) {
        eprintln!("champ: --commit cannot be combined with --permission-profile read-only");
        return 2;
    }
    let lifecycle = runtime_lifecycle::RuntimeLifecycle::new(
        runtime_lifecycle::InterfaceKind::Cli,
        flags.session.clone(),
    );
    let turn = match lifecycle.begin_turn() {
        Ok(guard) => guard,
        Err(e) => {
            eprintln!("champ: {e}");
            return 1;
        }
    };
    let mut hooks = TurnHooks {
        abort: Some(turn.abort_flag()),
        cancel: Some(turn.cancel_handle()),
        on_tool_output: if flags.json {
            Some(Arc::new(|id: &str, name: &str, chunk: &str| {
                let _ = jsonl::JsonlEventSink::new().tool_output(id, name, chunk);
            }))
        } else {
            None
        },
        ..TurnHooks::default()
    };
    let mut jsonl_sink = if flags.json {
        Some(jsonl::JsonlEventSink::new())
    } else {
        None
    };
    let headless = flags.json || flags.rpc || !stdin_is_tty();
    let res = run_turn_with_trace(
        workspace,
        flags,
        task,
        headless,
        &mut hooks,
        &mut jsonl_sink,
        None,
        None,
    )
    .await;
    let code = match res {
        Ok((reply, status, tool_trace)) => {
            let terminal =
                runtime_lifecycle::TerminalStatus::from_loop_status(status, turn.is_cancelled());
            let _ = turn.finish(terminal);
            if terminal == runtime_lifecycle::TerminalStatus::Cancelled {
                crate::error::ChampError::Cancelled.exit_code()
            } else {
                let model = resolve_flags_endpoint_in_workspace(workspace, flags)
                    .map(|e| e.model)
                    .unwrap_or_else(|_| "unknown".into());
                let _ = crate::session_log::append_agent_turn_with_tools(
                    workspace,
                    flags.session.as_deref(),
                    &model,
                    task,
                    &reply,
                    &tool_trace,
                );
                if status == "budget_exhausted" && reply.to_ascii_lowercase().contains("wall-clock")
                {
                    124
                } else {
                    0
                }
            }
        }
        Err(e) => {
            let _ = turn.finish(runtime_lifecycle::TerminalStatus::Failed);
            let msg = e.to_string();
            if let Some(sink) = jsonl_sink.as_mut() {
                let _ = sink.error(&msg);
                let _ = sink.session_completed("failed");
            }
            eprintln!("champ: {msg}");
            e.exit_code()
        }
    };
    lifecycle.close();
    code
}

fn extract_turn_tool_trace(messages: &[Value]) -> Vec<Value> {
    const MAX_TRACE_CONTENT_CHARS: usize = 4_000;
    let mut out = Vec::new();
    for msg in messages {
        let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
        if role == "assistant" {
            if let Some(tcs) = msg.get("tool_calls").and_then(|v| v.as_array()) {
                if !tcs.is_empty() {
                    out.push(json!({
                        "role": "assistant",
                        "content": msg.get("content").and_then(|v| v.as_str()).unwrap_or(""),
                        "tool_calls": tcs,
                    }));
                }
            }
        } else if role == "tool" {
            let raw = msg.get("content").and_then(|v| v.as_str()).unwrap_or("");
            let scrubbed = crate::security::scrub_secrets_unbounded(raw);
            let content = if scrubbed.chars().count() > MAX_TRACE_CONTENT_CHARS {
                let head: String = scrubbed.chars().take(MAX_TRACE_CONTENT_CHARS).collect();
                format!("{head}\n… [truncated in session log]")
            } else {
                scrubbed
            };
            out.push(json!({
                "role": "tool",
                "tool_call_id": msg.get("tool_call_id").and_then(|v| v.as_str()).unwrap_or(""),
                "content": content,
            }));
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub async fn run_turn(
    workspace: &Path,
    flags: &Flags,
    task: &str,
    headless: bool,
    hooks: &mut TurnHooks,
    jsonl: &mut Option<jsonl::JsonlEventSink>,
    endpoint: Option<&llm::LlmEndpoint>,
    mcp: Option<&crate::mcp_client::McpHub>,
) -> crate::error::ChampResult<(String, &'static str)> {
    run_turn_with_trace(
        workspace, flags, task, headless, hooks, jsonl, endpoint, mcp,
    )
    .await
    .map(|(reply, status, _)| (reply, status))
}

#[allow(clippy::too_many_arguments)]
pub async fn run_turn_with_trace(
    workspace: &Path,
    flags: &Flags,
    task: &str,
    headless: bool,
    hooks: &mut TurnHooks,
    jsonl: &mut Option<jsonl::JsonlEventSink>,
    endpoint: Option<&llm::LlmEndpoint>,
    _mcp: Option<&crate::mcp_client::McpHub>,
) -> crate::error::ChampResult<(String, &'static str, Vec<Value>)> {
    let profile = crate::policy_cmd::resolve_permission_profile_for_flags(flags)
        .map_err(crate::error::ChampError::from_message)?;
    let read_only = profile.read_only();
    if flags.commit && read_only {
        return Err(crate::error::ChampError::validation(
            "commit",
            "--commit cannot be combined with read-only permission profile",
        ));
    }
    let auto_approve = profile.auto_approve();
    let max_iter = flags.max_iterations.unwrap_or(40);
    let ep = if let Some(e) = endpoint {
        e.clone()
    } else {
        resolve_flags_endpoint_in_workspace(workspace, flags)?
    };
    let mut ctx = AgentRuntimeContext::new(workspace, ep.clone(), read_only, auto_approve).await;
    if let Some(ref ssh_spec) = flags.ssh_workspace {
        match crate::remote_ssh::parse_ssh_workspace_spec(ssh_spec) {
            Ok(mut target) => {
                target.control_path = flags.ssh_control_path.as_ref().map(PathBuf::from);
                target.mount_point = flags.ssh_mount_point.as_ref().map(PathBuf::from);
                let mode_note = if let Some(ref mp) = target.mount_point {
                    format!(
                        "mounted locally via sshfs at {} (file tools operate directly on the mount; run_terminal_cmd executes on the remote server)",
                        mp.display()
                    )
                } else {
                    "connected over SSH transport".to_string()
                };
                ctx.append_system_instruction(&format!(
                    "Remote SSH workspace active: {} (remote path: {}; {mode_note})",
                    target.display_uri, target.remote_path
                ));
                ctx.ssh_target = Some(target);
            }
            Err(e) => {
                return Err(crate::error::ChampError::validation(
                    "ssh_workspace",
                    format!("invalid SSH workspace '{ssh_spec}': {e}"),
                ))
            }
        }
    }
    if let Some(ref file_path) = flags.file {
        let trimmed = file_path.trim();
        if !trimmed.is_empty() {
            ctx.append_system_instruction(&format!("Target file context (--file): {trimmed}"));
        }
    }
    for img_path in &flags.images {
        match crate::multimodal::load_image_attachment_in_workspace(workspace, img_path) {
            Ok(att) => ctx.pending_images.push(att),
            Err(e) => {
                return Err(crate::error::ChampError::validation(
                    "image",
                    format!("invalid --image '{img_path}': {e}"),
                ))
            }
        }
    }
    if let Some(skill_name) = &flags.skill {
        if let Some(sk) = crate::skills::resolve_skill(workspace, skill_name, flags.no_skills) {
            ctx.activate_skill_with_input(&sk, Some(task));
        }
    }
    let effective_session_id = if let Some(ref import_path) = flags.import_session {
        let imported_id = crate::session::import_session_file(
            workspace,
            Path::new(import_path),
            flags.session.as_deref(),
        )
        .map_err(crate::error::ChampError::session)?;
        let count = ctx
            .load_session(&imported_id)
            .map_err(crate::error::ChampError::session)?;
        if count > 0 && jsonl.is_none() {
            eprintln!("champ: imported session {imported_id} ({count} message(s) in context)");
        }
        Some(imported_id)
    } else if let Some(id) = flags.session.as_deref() {
        let count = ctx
            .load_session(id)
            .map_err(crate::error::ChampError::session)?;
        if count > 0 && jsonl.is_none() {
            eprintln!("champ: resumed session {id} ({count} message(s) in context)");
        }
        Some(id.to_string())
    } else {
        None
    };

    if let Some(sink) = jsonl.as_mut() {
        let _ = sink.start_session(
            &workspace.display().to_string(),
            effective_session_id.as_deref(),
            Some(&ep.model),
            flags
                .mode
                .as_ref()
                .map(|m| format!("{m:?}"))
                .unwrap_or_else(|| "oneshot".into())
                .as_str(),
        );
    }

    run_session_hooks(
        HookEvent::SessionStart,
        effective_session_id.as_deref(),
        workspace,
    )
    .await;
    let msg_start = ctx.messages.len();
    let result = run_loop_with_ctx(
        &mut ctx,
        task,
        effective_session_id.as_deref(),
        max_iter,
        headless,
        hooks,
        jsonl,
        None,
    )
    .await;
    let tool_trace = ctx
        .messages
        .get(msg_start..)
        .map(extract_turn_tool_trace)
        .unwrap_or_default();
    let mut commit_err: Option<crate::error::ChampError> = None;
    if flags.commit {
        if let Ok((_, "success")) = &result {
            let paths: Vec<String> = ctx.last_turn_edited_paths.clone();
            if !paths.is_empty() {
                let allow_dirty = flags.force
                    || std::env::var("CHAMP_COMMIT_ALLOW_DIRTY")
                        .ok()
                        .is_some_and(|v| v.trim() == "1" || v.eq_ignore_ascii_case("true"));
                match commit_agent_changes_with_options(
                    workspace,
                    &paths,
                    task,
                    &ctx.last_turn_pre_dirty,
                    allow_dirty,
                    None,
                )
                .await
                {
                    Ok((hash, subject)) => {
                        if jsonl.is_none() {
                            eprintln!("champ: committed {hash} ({subject})");
                        }
                    }
                    Err(reason) => {
                        eprintln!("champ: --commit failed: {reason}");
                        commit_err = Some(reason);
                    }
                }
            }
        }
    }
    run_session_hooks(
        HookEvent::SessionEnd,
        effective_session_id.as_deref(),
        workspace,
    )
    .await;
    ctx.shutdown().await;

    if let Some(err) = commit_err {
        if let Some(sink) = jsonl.as_mut() {
            let _ = sink.error(&err.to_string());
            let _ = sink.session_completed_with_usage("error", Some(&ctx.cumulative_usage));
        }
        return Err(err);
    }

    if let Some(sink) = jsonl.as_mut() {
        match &result {
            Ok((_, status)) => {
                let final_status = if *status == "cancelled" {
                    "cancelled"
                } else {
                    "completed"
                };
                let _ =
                    sink.session_completed_with_usage(final_status, Some(&ctx.cumulative_usage));
            }
            Err(msg) => {
                let _ = sink.error(msg);
                let _ = sink.session_completed_with_usage("failed", Some(&ctx.cumulative_usage));
            }
        }
    }
    result
        .map(|(reply, status)| (reply, status, tool_trace))
        .map_err(crate::error::ChampError::from_message)
}

pub fn permission_read_only(flags: &Flags) -> bool {
    crate::policy_cmd::resolve_permission_profile_for_flags(flags)
        .map(crate::policy_cmd::PermissionProfile::read_only)
        .unwrap_or(true)
}

fn stdin_is_tty() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
}

async fn finish_budget_limited_turn(
    turn_sm: &mut turn_state::TurnStateMachine,
    ctx: &AgentRuntimeContext,
    session_id: Option<&str>,
    detail: &str,
) -> Result<(String, &'static str), String> {
    let _ = run_lifecycle_hooks(HookEvent::Stop, session_id, None, &ctx.workspace).await;
    advance_turn_phase(turn_sm, turn_state::TurnPhase::Completed)?;
    Ok((
        wall_clock::synthesize_budget_exhausted_answer(detail),
        "budget_exhausted",
    ))
}

/// Expand `@file[:start-end]`, `@Git`, `@Codebase`, `@Docs`, and `@Web` context mentions
/// before LLM inference, enforcing workspace containment and policy `DENY` rules.
pub async fn expand_at_mentions(ctx: &mut AgentRuntimeContext, prompt: &str) -> String {
    if !prompt.contains('@') {
        return prompt.to_string();
    }
    const MAX_FILE_MENTIONS: usize = 5;
    const MAX_BYTES_PER_FILE: usize = 16_384;
    const MAX_TOTAL_BYTES: usize = 48_000;

    let mut raw_tokens: Vec<String> = Vec::new();
    let bytes = prompt.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let valid_boundary = i == 0
                || matches!(
                    bytes[i - 1],
                    b' ' | b'\t' | b'\n' | b'\r' | b'(' | b'[' | b'{' | b'"' | b'\''
                );
            if valid_boundary {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len()
                    && !matches!(
                        bytes[end],
                        b' ' | b'\t'
                            | b'\n'
                            | b'\r'
                            | b','
                            | b';'
                            | b')'
                            | b']'
                            | b'}'
                            | b'"'
                            | b'\''
                    )
                {
                    end += 1;
                }
                let tok = prompt[start..end].trim_end_matches(['.', '?', '!']);
                if !tok.is_empty() && !raw_tokens.iter().any(|t| t == tok) {
                    raw_tokens.push(tok.to_string());
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    if raw_tokens.is_empty() {
        return prompt.to_string();
    }

    let query_without_mentions = prompt
        .split_whitespace()
        .filter(|w| !w.starts_with('@'))
        .collect::<Vec<_>>()
        .join(" ");

    let layers = crate::policy_cmd::load_policy_layers_struct(&ctx.workspace, None)
        .map(|l| l.with_session_rules(&ctx.session_policy_rules))
        .ok();

    let mut blocks: Vec<String> = Vec::new();
    let mut total_bytes = 0usize;
    let mut file_count = 0usize;

    for tok in raw_tokens {
        if total_bytes >= MAX_TOTAL_BYTES {
            break;
        }
        match tok.as_str() {
            "Git" | "git" => {
                let status = tools::execute_inner_with_context(
                    &ctx.workspace,
                    "git_status",
                    &json!({}),
                    ctx.auto_approve,
                    true,
                    &ctx.session_policy_rules,
                    &mut ctx.pending_edits,
                    None,
                    ctx.allowed_write_paths.as_deref(),
                )
                .await
                .unwrap_or_default();
                let diff = tools::execute_inner_with_context(
                    &ctx.workspace,
                    "git_diff",
                    &json!({}),
                    ctx.auto_approve,
                    true,
                    &ctx.session_policy_rules,
                    &mut ctx.pending_edits,
                    None,
                    ctx.allowed_write_paths.as_deref(),
                )
                .await
                .unwrap_or_default();
                let combined: String = format!("{status}\n{diff}").chars().take(8_000).collect();
                if !combined.trim().is_empty() {
                    total_bytes += combined.len();
                    blocks.push(format!(
                        "<context mention=\"@Git\">\n{}\n</context>",
                        combined.trim()
                    ));
                }
            }
            "Codebase" | "codebase" => {
                let q = if query_without_mentions.is_empty() {
                    "main architecture entrypoints"
                } else {
                    query_without_mentions.as_str()
                };
                if let Ok(out) = tools::execute_inner_with_context(
                    &ctx.workspace,
                    "codebase_search",
                    &json!({ "query": q, "topK": 5 }),
                    ctx.auto_approve,
                    true,
                    &ctx.session_policy_rules,
                    &mut ctx.pending_edits,
                    None,
                    ctx.allowed_write_paths.as_deref(),
                )
                .await
                {
                    let clipped: String = out.chars().take(8_000).collect();
                    total_bytes += clipped.len();
                    blocks.push(format!(
                        "<context mention=\"@Codebase\">\n{}\n</context>",
                        clipped.trim()
                    ));
                }
            }
            "Docs" | "docs" => {
                let q = if query_without_mentions.is_empty() {
                    "architecture"
                } else {
                    query_without_mentions.as_str()
                };
                if let Ok(out) = tools::execute_inner_with_context(
                    &ctx.workspace,
                    "search_docs",
                    &json!({ "query": q }),
                    ctx.auto_approve,
                    true,
                    &ctx.session_policy_rules,
                    &mut ctx.pending_edits,
                    None,
                    ctx.allowed_write_paths.as_deref(),
                )
                .await
                {
                    let clipped: String = out.chars().take(6_000).collect();
                    total_bytes += clipped.len();
                    blocks.push(format!(
                        "<context mention=\"@Docs\">\n{}\n</context>",
                        clipped.trim()
                    ));
                }
            }
            "Web" | "web" => {
                if integrations::are_web_tools_enabled() && !query_without_mentions.is_empty() {
                    if let Ok(out) = integrations::web_search(&query_without_mentions, 4).await {
                        let clipped: String = out.chars().take(4_000).collect();
                        total_bytes += clipped.len();
                        blocks.push(format!(
                            "<context mention=\"@Web\">\n{}\n</context>",
                            clipped.trim()
                        ));
                    }
                }
            }
            other => {
                if crate::multimodal::is_image_path(other) {
                    continue;
                }
                if file_count >= MAX_FILE_MENTIONS {
                    continue;
                }
                // Parse optional `:start-end` or `:line` suffix.
                let (rel_part, range_opt) = if let Some((p, r)) = other.rsplit_once(':') {
                    let parsed_range = if let Some((a, b)) = r.split_once('-') {
                        match (a.parse::<usize>(), b.parse::<usize>()) {
                            (Ok(s), Ok(e)) if s >= 1 && e >= s => Some((s, e)),
                            _ => None,
                        }
                    } else if let Ok(line) = r.parse::<usize>() {
                        (line >= 1).then_some((line, line))
                    } else {
                        None
                    };
                    if parsed_range.is_some() {
                        (p, parsed_range)
                    } else {
                        (other, None)
                    }
                } else {
                    (other, None)
                };
                // Enforce workspace containment and policy DENY rules.
                let Ok(resolved) = tools::resolve_in_workspace(&ctx.workspace, rel_part) else {
                    continue;
                };
                if !resolved.is_file() {
                    continue;
                }
                if let Some(ref l) = layers {
                    if !crate::policy_cmd::is_path_readable_under_policy(
                        l,
                        &ctx.workspace,
                        rel_part,
                        true,
                        ctx.auto_approve,
                    ) {
                        blocks.push(format!(
                            "<context mention=\"@{other}\" status=\"denied\">Blocked by workspace policy</context>"
                        ));
                        continue;
                    }
                }
                let Ok(contained) =
                    contained_fs::ContainedPath::open_read(&ctx.workspace, rel_part)
                else {
                    continue;
                };
                let Ok(raw_text) = contained.read_to_string_lossy_capped(MAX_BYTES_PER_FILE) else {
                    continue;
                };
                let body = if let Some((start_l, end_l)) = range_opt {
                    raw_text
                        .lines()
                        .enumerate()
                        .filter(|(idx, _)| {
                            let ln = idx + 1;
                            ln >= start_l && ln <= end_l
                        })
                        .map(|(idx, l)| format!("{}: {l}", idx + 1))
                        .collect::<Vec<_>>()
                        .join("\n")
                } else {
                    raw_text
                        .lines()
                        .enumerate()
                        .map(|(idx, l)| format!("{}: {l}", idx + 1))
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                let remaining = MAX_TOTAL_BYTES.saturating_sub(total_bytes);
                let clipped: String = body
                    .chars()
                    .take(remaining.min(MAX_BYTES_PER_FILE))
                    .collect();
                total_bytes += clipped.len();
                file_count += 1;
                record_file_read(ctx, &json!({ "path": rel_part }));
                blocks.push(format!(
                    "<context mention=\"@{other}\">\n{clipped}\n</context>"
                ));
            }
        }
    }

    if blocks.is_empty() {
        prompt.to_string()
    } else {
        format!("{prompt}\n\n{}", blocks.join("\n\n"))
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn run_loop_with_ctx(
    ctx: &mut AgentRuntimeContext,
    task: &str,
    session_id: Option<&str>,
    max_iter: u32,
    headless: bool,
    hooks: &mut TurnHooks,
    jsonl: &mut Option<jsonl::JsonlEventSink>,
    print_stdout_deltas: Option<bool>,
) -> Result<(String, &'static str), String> {
    if let Some(sid) = session_id {
        ctx.session_id = Some(sid.to_string());
    }
    ctx.last_turn_edited_paths.clear();
    ctx.last_turn_task = task.to_string();
    ctx.last_turn_pre_dirty = snapshot_git_status_paths(&ctx.workspace)
        .await
        .map(|s| s.dirty)
        .unwrap_or_default();
    let mut verify_attempts: u32 = 0;
    let mut stop_hook_continuations: u32 = 0;
    const MAX_STOP_HOOK_CONTINUATIONS: u32 = 2;
    let prompt_hook = run_lifecycle_hooks(
        HookEvent::UserPromptSubmit,
        ctx.session_id.as_deref(),
        Some(task),
        &ctx.workspace,
    )
    .await;
    if let Some(reason) = prompt_hook.blocked {
        return Err(format!("Prompt blocked by policy/hooks: {reason}"));
    }
    let expanded_task = expand_at_mentions(ctx, task).await;
    let mut effective_task = match prompt_hook.additional_context {
        Some(extra) => format!("{expanded_task}\n\n[Hook context]\n{extra}"),
        None => expanded_task,
    };
    let mut turn_images = std::mem::take(&mut ctx.pending_images);
    for img_ref in crate::multimodal::extract_at_image_mentions(task) {
        if turn_images.len() >= crate::multimodal::MAX_IMAGES_PER_MESSAGE {
            break;
        }
        match crate::multimodal::load_image_attachment_in_workspace(&ctx.workspace, &img_ref) {
            Ok(att) => {
                if !turn_images.iter().any(|existing| existing.path == att.path) {
                    turn_images.push(att);
                }
            }
            Err(e) => {
                effective_task.push_str(&format!(
                    "\n\n[Image attachment warning for @{img_ref}: {e}]"
                ));
            }
        }
    }
    let user_msg = if turn_images.is_empty() {
        json!({ "role": "user", "content": effective_task })
    } else {
        let img_vals: Vec<Value> = turn_images
            .iter()
            .map(crate::multimodal::ImageAttachment::to_message_value)
            .collect();
        json!({
            "role": "user",
            "content": effective_task,
            "_images": img_vals
        })
    };
    ctx.messages.push(user_msg);
    let mut tools = ctx.tool_specs();
    let stream_to_stdout =
        print_stdout_deltas.unwrap_or_else(|| jsonl.is_none() && hooks.on_text.is_none());

    let mut loop_guard = loop_guard::LoopGuard::default();
    let mut loop_guard_triggers: u32 = 0;
    let turn_started = std::time::Instant::now();
    let turn_start_unix_ns = crate::telemetry::now_unix_nanos();
    let turn_trace_id = crate::telemetry::new_trace_id();
    let turn_root_span_id = crate::telemetry::new_span_id();
    let usage_at_turn_start = ctx.cumulative_usage.clone();
    let turn_budget = wall_clock::turn_wall_clock_budget();
    let base_budget = ctx.run_budget.clone().unwrap_or_else(|| {
        let mut env_budget = budget::RunBudget::from_env();
        if env_budget.max_elapsed_secs.is_none() {
            env_budget.max_elapsed_secs = Some(turn_budget.as_secs());
        }
        env_budget
    });
    let effective_budget = base_budget.clamped_to_turns(max_iter);
    let mut budget_tracker = budget::BudgetTracker::new(effective_budget.clone());
    ctx.run_budget = Some(effective_budget);
    ctx.last_stop_reason = None;
    ctx.last_budget_usage = Some(budget_tracker.usage());
    ctx.pending_child_budget_usages.clear();
    let mut turn_sm = turn_state::TurnStateMachine::new(
        ctx.session_id
            .clone()
            .unwrap_or_else(|| "ephemeral".to_string()),
    );
    let mut dedup = recovery::CallDeduplicator::from_messages(&ctx.messages);
    let mut turn_file_cp_id: Option<String> = None;

    for iter in 0..max_iter {
        if ctx.mcp.refresh_dirty_tools().await > 0 {
            tools = ctx.tool_specs();
        }
        for ev in ctx.mcp.drain_channel_events() {
            if ev.method != "notifications/tools/list_changed" {
                ctx.messages.push(json!({
                    "role": "user",
                    "content": ev.to_framed_prompt()
                }));
            }
        }
        if hooks.is_cancelled() {
            ctx.last_stop_reason = Some(budget::StopReason::UserCancelled);
            ctx.last_budget_usage = Some(budget_tracker.usage());
            advance_turn_phase(&mut turn_sm, turn_state::TurnPhase::Cancelled)?;
            return Ok(("".into(), "cancelled"));
        }
        if let Some(target) = hooks
            .take_pending_model_switch
            .as_mut()
            .and_then(|take| take())
        {
            match ctx.switch_model(&target) {
                Ok(ep) => {
                    tools = ctx.tool_specs();
                    if let Some(cb) = hooks.on_model_switched.as_mut() {
                        cb(Ok(&ep));
                    }
                }
                Err(err) => {
                    if let Some(cb) = hooks.on_model_switched.as_mut() {
                        cb(Err(&err));
                    }
                }
            }
        }
        if turn_started.elapsed() >= turn_budget {
            let reason = budget::StopReason::Timeout {
                elapsed_secs: turn_started.elapsed().as_secs(),
                limit_secs: turn_budget.as_secs(),
            };
            ctx.last_stop_reason = Some(reason.clone());
            ctx.last_budget_usage = Some(budget_tracker.usage());
            crate::diag_log::log_warn("budget", &reason.display_label());
            return finish_budget_limited_turn(
                &mut turn_sm,
                ctx,
                session_id,
                &format!(
                    "Global turn wall-clock budget ({:.0}s) was exhausted at iteration {iter}.",
                    turn_budget.as_secs_f64()
                ),
            )
            .await;
        }
        if let Some(ref mut take_steer) = hooks.take_steering_messages {
            for steer in take_steer() {
                let trimmed = steer.trim();
                if !trimmed.is_empty() {
                    ctx.messages.push(json!({
                        "role": "user",
                        "content": format!("[User steering] {trimmed}")
                    }));
                }
            }
        }
        if let Some(stop_reason) = budget_tracker.check() {
            ctx.last_stop_reason = Some(stop_reason.clone());
            ctx.last_budget_usage = Some(budget_tracker.usage());
            crate::diag_log::log_warn("budget", &stop_reason.display_label());
            return finish_budget_limited_turn(
                &mut turn_sm,
                ctx,
                session_id,
                &format!("Run stopped: {}", stop_reason.display_label()),
            )
            .await;
        }
        budget_tracker.record_turn();
        ctx.last_budget_usage = Some(budget_tracker.usage());

        advance_turn_phase(&mut turn_sm, turn_state::TurnPhase::CompactingContext)?;
        let _compact_report = ctx
            .compact_with_tools(&tools, false, hooks.abort.as_deref())
            .await;
        const MAX_CONTEXT_OVERFLOW_RETRIES: u8 = 2;
        let mut overflow_attempt: u8 = 0;
        let mut resp = loop {
            advance_turn_phase(
                &mut turn_sm,
                turn_state::TurnPhase::StreamingModel {
                    attempt: overflow_attempt.saturating_add(1),
                },
            )?;
            let ep = ctx.endpoint.clone();
            let route_reason = providers::describe_routing_reason(Some(&ctx.workspace), &ep, None);
            crate::routing_state::record_coding_turn(
                &ep.id,
                ep.kind.as_str(),
                &ep.model,
                &route_reason,
            );
            let abort_ref = hooks.abort.as_deref();
            let mut router = ThinkingTagRouter::default();

            let mut delta_cb = |chunk: &str| {
                let (vis, reason) = router.push(chunk);
                if !reason.is_empty() {
                    if let Some(cb) = hooks.on_reasoning.as_mut() {
                        cb(&reason);
                    }
                }
                if vis.is_empty() {
                    return;
                }
                if let Some(sink) = jsonl.as_mut() {
                    let _ = sink.message_delta(&vis);
                } else if let Some(cb) = hooks.on_text.as_mut() {
                    cb(&vis);
                } else if stream_to_stdout {
                    use std::io::Write;
                    print!("{vis}");
                    let _ = std::io::stdout().flush();
                }
            };

            match llm::chat_stream_with_failover(
                &ep,
                Some(&ctx.workspace),
                &ctx.messages,
                &tools,
                Some(&mut delta_cb),
                abort_ref,
            )
            .await
            {
                Ok((r, used_ep, failover_from)) => {
                    if let Some(ref from_name) = failover_from {
                        let reason = providers::describe_routing_reason(
                            Some(&ctx.workspace),
                            &used_ep,
                            Some(from_name.as_str()),
                        );
                        crate::routing_state::record_coding_turn(
                            &used_ep.id,
                            used_ep.kind.as_str(),
                            &used_ep.model,
                            &reason,
                        );
                    }
                    let (tail_vis, tail_reason) = router.finish();
                    if !tail_reason.is_empty() {
                        if let Some(cb) = hooks.on_reasoning.as_mut() {
                            cb(&tail_reason);
                        }
                    }
                    if !tail_vis.is_empty() {
                        if let Some(sink) = jsonl.as_mut() {
                            let _ = sink.message_delta(&tail_vis);
                        } else if let Some(cb) = hooks.on_text.as_mut() {
                            cb(&tail_vis);
                        } else if stream_to_stdout {
                            use std::io::Write;
                            print!("{tail_vis}");
                            let _ = std::io::stdout().flush();
                        }
                    }
                    break r;
                }
                Err(e) if e == "aborted" => {
                    advance_turn_phase(&mut turn_sm, turn_state::TurnPhase::Cancelled)?;
                    return Ok(("".into(), "cancelled"));
                }
                Err(e) if overflow_attempt < MAX_CONTEXT_OVERFLOW_RETRIES => {
                    if let Some(overflow) = compaction::parse_context_overflow(&e) {
                        if let Some(limit) = overflow.context_limit {
                            if limit > 0 && limit < ctx.endpoint.capabilities.context_window {
                                ctx.endpoint.capabilities.context_window = limit;
                            }
                        }
                        if let Some(prompt_toks) = overflow.prompt_tokens {
                            ctx.token_calibration
                                .observe(&ctx.messages, prompt_toks as u64);
                        }
                        advance_turn_phase(&mut turn_sm, turn_state::TurnPhase::CompactingContext)?;
                        let report = ctx
                            .compact_with_tools(&tools, true, hooks.abort.as_deref())
                            .await;
                        let reduced = report.tokens_after < report.tokens_before;
                        if reduced {
                            overflow_attempt += 1;
                            if jsonl.is_none() && hooks.on_text.is_none() {
                                eprintln!(
                                    "champ: context overflow ({} -> {} est. tokens, limit {}); compacted and retrying…",
                                    report.tokens_before,
                                    report.tokens_after,
                                    ctx.endpoint.capabilities.context_window
                                );
                            }
                            continue;
                        }
                    }
                    advance_turn_phase(
                        &mut turn_sm,
                        turn_state::TurnPhase::Failed { reason: e.clone() },
                    )?;
                    if let Some(sink) = jsonl.as_mut() {
                        let _ = sink.error(&e);
                    }
                    if let Some(cb) = hooks.on_text.as_mut() {
                        cb("");
                    }
                    return Err(e);
                }
                Err(e) => {
                    advance_turn_phase(
                        &mut turn_sm,
                        turn_state::TurnPhase::Failed { reason: e.clone() },
                    )?;
                    if let Some(sink) = jsonl.as_mut() {
                        let _ = sink.error(&e);
                    }
                    if let Some(cb) = hooks.on_text.as_mut() {
                        cb("");
                    }
                    return Err(e);
                }
            }
        };
        resp.content = strip_thinking_tags(&resp.content);

        if let Some(ref u) = resp.usage {
            let prompt_eff = u.effective_prompt_tokens(ctx.endpoint.kind);
            ctx.token_calibration.observe(&ctx.messages, prompt_eff);
            ctx.last_usage = Some(u.clone());
            ctx.cumulative_usage.prompt_tokens += prompt_eff;
            ctx.cumulative_usage.completion_tokens += u.completion_tokens;
            ctx.cumulative_usage.total_tokens += u.total_tokens;
            ctx.cumulative_usage.cache_read_tokens += u.cache_read_tokens;
            ctx.cumulative_usage.cache_creation_tokens += u.cache_creation_tokens;
            ctx.cumulative_usage.estimated_cost_usd += u.estimated_cost_usd;
            budget_tracker.record_tokens(u.total_tokens);
        }
        ctx.messages.push(resp.to_assistant_message());

        if resp.tool_calls.is_empty() {
            if let Err(reason) = check_completion_finish_reason(&resp.finish_reason) {
                if let Some(sink) = jsonl.as_mut() {
                    let _ = sink.message_completed_with_usage(
                        &resp.content,
                        "failed",
                        resp.usage.as_ref(),
                    );
                } else if stream_to_stdout
                    && !resp.content.ends_with('\n')
                    && !resp.content.is_empty()
                {
                    println!();
                }
                if let (Some(sid), Some(cp_id)) =
                    (ctx.session_id.as_deref(), turn_file_cp_id.as_deref())
                {
                    let _ = crate::session_log::record_post_checkpoint_hashes(
                        &ctx.workspace,
                        sid,
                        cp_id,
                    );
                }
                if let Ok(Some(rev_id)) =
                    crate::review_cmd::record_agent_edits(&ctx.workspace, &ctx.pending_edits)
                {
                    if jsonl.is_none() && hooks.on_text.is_none() {
                        eprintln!(
                            "champ: recorded review {rev_id} — \"champ review list\" to inspect"
                        );
                    }
                    ctx.pending_edits.clear();
                }
                let _ = run_lifecycle_hooks(
                    HookEvent::Stop,
                    ctx.session_id.as_deref(),
                    None,
                    &ctx.workspace,
                )
                .await;
                advance_turn_phase(
                    &mut turn_sm,
                    turn_state::TurnPhase::Failed {
                        reason: reason.clone(),
                    },
                )?;
                return Err(reason);
            }
            if let Some(sink) = jsonl.as_mut() {
                let _ = sink.message_completed_with_usage(
                    &resp.content,
                    "completed",
                    resp.usage.as_ref(),
                );
            } else if stream_to_stdout && !resp.content.ends_with('\n') && !resp.content.is_empty()
            {
                println!();
            }
            if let (Some(sid), Some(cp_id)) =
                (ctx.session_id.as_deref(), turn_file_cp_id.as_deref())
            {
                let _ =
                    crate::session_log::record_post_checkpoint_hashes(&ctx.workspace, sid, cp_id);
            }
            for edit in &ctx.pending_edits {
                if !ctx.last_turn_edited_paths.contains(&edit.path) {
                    ctx.last_turn_edited_paths.push(edit.path.clone());
                }
            }
            if !ctx.last_turn_edited_paths.is_empty() {
                if let Some(verify_cmd) = verify::resolve_verify_command_for_edits(
                    &ctx.workspace,
                    &ctx.last_turn_edited_paths,
                ) {
                    let cancel_handle = hooks.effective_cancel();
                    let vr = verify::run_verify_command_async(
                        &ctx.workspace,
                        &verify_cmd,
                        verify::resolve_verify_timeout(),
                        cancel_handle.as_ref(),
                    )
                    .await;
                    if hooks.is_cancelled() {
                        advance_turn_phase(&mut turn_sm, turn_state::TurnPhase::Cancelled)?;
                        return Ok(("".into(), "cancelled"));
                    }
                    let outcome = if vr.passed {
                        "pass"
                    } else if vr.timed_out {
                        "timeout"
                    } else {
                        "fail"
                    };
                    crate::audit_log::record_tool_with_duration(
                        &ctx.workspace,
                        "auto_verify",
                        "auto",
                        outcome,
                        Some(&format!("cmd={} exit={:?}", vr.command, vr.exit_code)),
                        Some(vr.duration_ms),
                    );
                    if vr.passed {
                        crate::diag_log::log_info(
                            "auto_verify",
                            &format!("passed cmd={} ({}ms)", vr.command, vr.duration_ms),
                        );
                        if jsonl.is_none() && hooks.on_text.is_none() {
                            eprintln!(
                                "champ: verify passed ({}, {}ms)",
                                vr.command, vr.duration_ms
                            );
                        }
                    } else {
                        verify_attempts = verify_attempts.saturating_add(1);
                        let timeout_note = if vr.timed_out { " (timed out)" } else { "" };
                        let failure_reason = format!(
                            "Automatic post-edit verification failed (`{}` exited {:?}{timeout_note}).\n\nOutput:\n{}",
                            vr.command, vr.exit_code, vr.output_tail
                        );
                        crate::diag_log::log_warn(
                            "auto_verify",
                            &format!(
                                "failed cmd={} exit={:?} timed_out={} attempt={}/{} ({}ms)",
                                vr.command,
                                vr.exit_code,
                                vr.timed_out,
                                verify_attempts,
                                MAX_AUTO_VERIFY_ATTEMPTS,
                                vr.duration_ms
                            ),
                        );
                        if iter + 1 < max_iter && verify_attempts < MAX_AUTO_VERIFY_ATTEMPTS {
                            let feedback = format!(
                                "Automatic post-edit verification failed (`{}` exited {:?}{timeout_note}). Fix the issues and verify again.\n\nOutput:\n{}",
                                vr.command, vr.exit_code, vr.output_tail
                            );
                            ctx.messages
                                .push(json!({ "role": "user", "content": feedback }));
                            continue;
                        }
                        if let Ok(Some(rev_id)) = crate::review_cmd::record_agent_edits(
                            &ctx.workspace,
                            &ctx.pending_edits,
                        ) {
                            if jsonl.is_none() && hooks.on_text.is_none() {
                                eprintln!(
                                    "champ: recorded review {rev_id} — \"champ review list\" to inspect"
                                );
                            }
                            ctx.pending_edits.clear();
                        }
                        let _ = run_lifecycle_hooks(
                            HookEvent::Stop,
                            ctx.session_id.as_deref(),
                            None,
                            &ctx.workspace,
                        )
                        .await;
                        advance_turn_phase(
                            &mut turn_sm,
                            turn_state::TurnPhase::Failed {
                                reason: failure_reason.clone(),
                            },
                        )?;
                        return Err(failure_reason);
                    }
                }
            }
            if let Ok(Some(rev_id)) =
                crate::review_cmd::record_agent_edits(&ctx.workspace, &ctx.pending_edits)
            {
                let note =
                    format!("champ: recorded review {rev_id} — \"champ review list\" to inspect");
                if jsonl.is_none() && hooks.on_text.is_none() {
                    eprintln!("{note}");
                }
                ctx.pending_edits.clear();
            }
            let stop_res = run_lifecycle_hooks(
                HookEvent::Stop,
                ctx.session_id.as_deref(),
                None,
                &ctx.workspace,
            )
            .await;
            if (stop_res.blocked.is_some() || stop_res.additional_context.is_some())
                && iter + 1 < max_iter
                && stop_hook_continuations < MAX_STOP_HOOK_CONTINUATIONS
            {
                stop_hook_continuations = stop_hook_continuations.saturating_add(1);
                let mut notice_parts = Vec::new();
                if let Some(reason) = stop_res.blocked {
                    notice_parts.push(format!("Stop hook requested continuation: {reason}"));
                }
                if let Some(extra) = stop_res.additional_context {
                    notice_parts.push(extra);
                }
                ctx.messages.push(json!({
                    "role": "user",
                    "content": format!("[Stop hook] {}", notice_parts.join("\n"))
                }));
                continue;
            }
            ctx.last_stop_reason = Some(budget::StopReason::Completed);
            let final_budget_usage = budget_tracker.usage();
            ctx.last_budget_usage = Some(final_budget_usage.clone());
            advance_turn_phase(&mut turn_sm, turn_state::TurnPhase::Completed)?;
            let turn_span = crate::telemetry::TelemetrySpan {
                trace_id: turn_trace_id,
                span_id: turn_root_span_id,
                parent_span_id: None,
                name: "champ.turn".into(),
                start_time_unix_nano: turn_start_unix_ns,
                end_time_unix_nano: crate::telemetry::now_unix_nanos(),
                ok: true,
                attributes: vec![
                    (
                        "llm.model".into(),
                        crate::telemetry::TelemetryAttr::Str(ctx.endpoint.model.clone()),
                    ),
                    (
                        "llm.provider".into(),
                        crate::telemetry::TelemetryAttr::Str(ctx.endpoint.kind.as_str().to_string()),
                    ),
                    (
                        "champ.iterations".into(),
                        crate::telemetry::TelemetryAttr::Int((iter + 1) as i64),
                    ),
                    (
                        "champ.tool_calls".into(),
                        crate::telemetry::TelemetryAttr::Int(final_budget_usage.tool_calls as i64),
                    ),
                ],
            };
            let turn_metrics = crate::telemetry::TurnMetrics {
                duration_ms: turn_started.elapsed().as_millis() as u64,
                prompt_tokens: ctx
                    .cumulative_usage
                    .prompt_tokens
                    .saturating_sub(usage_at_turn_start.prompt_tokens),
                completion_tokens: ctx
                    .cumulative_usage
                    .completion_tokens
                    .saturating_sub(usage_at_turn_start.completion_tokens),
                cache_read_tokens: ctx
                    .cumulative_usage
                    .cache_read_tokens
                    .saturating_sub(usage_at_turn_start.cache_read_tokens),
                estimated_cost_usd: (ctx.cumulative_usage.estimated_cost_usd
                    - usage_at_turn_start.estimated_cost_usd)
                    .max(0.0),
                tool_calls: final_budget_usage.tool_calls as u64,
                tool_failures: 0,
                compactions: 0,
                policy_denials: 0,
                model: ctx.endpoint.model.clone(),
                provider: ctx.endpoint.kind.as_str().to_string(),
            };
            crate::telemetry::spawn_export_if_enabled(vec![turn_span], turn_metrics);
            return Ok((resp.content, "success"));
        }

        if stream_to_stdout && !resp.content.is_empty() && !resp.content.ends_with('\n') {
            println!();
        }

        advance_turn_phase(&mut turn_sm, turn_state::TurnPhase::ValidatingToolCalls)?;
        let mut seen_in_batch = std::collections::HashSet::new();
        let parsed_calls: Vec<(String, String, Result<Value, String>)> = resp
            .tool_calls
            .iter()
            .map(|c| {
                let is_dup = dedup.already_executed(&c.id)
                    || (!c.id.is_empty() && !seen_in_batch.insert(c.id.clone()));
                if is_dup {
                    return (
                        c.id.clone(),
                        c.name.clone(),
                        Err(format!(
                            "duplicate tool call id '{}' was already executed; skipping re-execution",
                            c.id
                        )),
                    );
                }
                let raw = c.arguments.trim();
                let parsed = if raw.is_empty() {
                    Ok(json!({}))
                } else {
                    serde_json::from_str::<Value>(raw)
                        .or_else(|e| {
                            llm::repair_tool_json(raw)
                                .ok_or_else(|| format!("invalid tool arguments JSON: {e}"))
                        })
                };
                let validated = parsed.and_then(|val| {
                    let spec = find_tool_spec(&tools, &c.name);
                    recovery::validate_tool_args(&c.name, &val, spec)?;
                    Ok(val)
                });
                (c.id.clone(), c.name.clone(), validated)
            })
            .collect();

        let pending_approval_ids: Vec<String> = if !ctx.auto_approve && !headless {
            parsed_calls
                .iter()
                .filter(|(_, name, res)| {
                    res.is_ok() && crate::policy_cmd::tool_requires_approval(name)
                })
                .map(|(id, _, _)| id.clone())
                .collect()
        } else {
            Vec::new()
        };
        if !pending_approval_ids.is_empty() {
            advance_turn_phase(
                &mut turn_sm,
                turn_state::TurnPhase::AwaitingApproval {
                    pending_ids: pending_approval_ids,
                },
            )?;
        }

        if let Some(sid) = ctx.session_id.as_deref() {
            let mut mutpaths: Vec<String> = Vec::new();
            let mut has_any_mutating_tool = false;
            for (_, n, r) in &parsed_calls {
                if !tools::is_read_only_tool(n) && !matches!(n.as_str(), "todo_write" | "ask_user")
                {
                    has_any_mutating_tool = true;
                }
                if !is_mutating_file_tool(n) {
                    continue;
                }
                let Ok(v) = r else {
                    continue;
                };
                if let Some(p) = v.get("path").and_then(|p| p.as_str()) {
                    mutpaths.push(p.to_string());
                } else if n == "apply_patch" {
                    if let Some(patch_str) = v.get("patch").and_then(|p| p.as_str()) {
                        if let Ok(parsed) = tool_preview::parse_unified_patch(patch_str) {
                            for fp in parsed {
                                mutpaths.push(fp.path);
                            }
                        }
                    }
                }
            }
            if !mutpaths.is_empty() || (has_any_mutating_tool && turn_file_cp_id.is_none()) {
                let was_none = turn_file_cp_id.is_none();
                let user_turn_index = ctx
                    .messages
                    .iter()
                    .filter(|m| m.get("role").and_then(|v| v.as_str()) == Some("user"))
                    .count()
                    .max(1);
                let cp_id_opt = if !mutpaths.is_empty() {
                    ensure_turn_file_checkpoint(
                        &ctx.workspace,
                        sid,
                        &mut turn_file_cp_id,
                        &mutpaths,
                        user_turn_index,
                    )?
                } else {
                    ensure_turn_git_shadow_checkpoint(
                        &ctx.workspace,
                        sid,
                        &mut turn_file_cp_id,
                        user_turn_index,
                    )?
                };
                if let Some(cp_id) = cp_id_opt {
                    if was_none {
                        let _ = crate::session_log::append_checkpoint_with_file_id(
                            &ctx.workspace,
                            sid,
                            "pre-mutation",
                            "Automatic pre-edit checkpoint",
                            Some(&cp_id),
                        );
                    }
                    ctx.last_file_checkpoint_id = Some(cp_id);
                }
            }
        }

        for (id, name, arg_res) in &parsed_calls {
            let preview_args = arg_res.as_ref().cloned().unwrap_or_else(|_| json!({}));
            if let Some(sink) = jsonl.as_ref() {
                let _ = sink.tool_started(id, name, &preview_args);
            }
            if let Some(cb) = hooks.on_tool_start.as_mut() {
                cb(id, name, &preview_args);
            }
        }

        advance_turn_phase(
            &mut turn_sm,
            turn_state::TurnPhase::ExecutingTools {
                batch_id: format!("iter-{iter}"),
            },
        )?;
        ctx.last_budget_usage = Some(budget_tracker.usage());
        let (results, was_aborted) = execute_tool_batch(ctx, &parsed_calls, headless, hooks).await;
        for child_usage in ctx.pending_child_budget_usages.drain(..) {
            budget_tracker.merge_child_usage(&child_usage);
        }

        let mut loop_trigger: Option<loop_guard::LoopGuardTrigger> = None;
        for ((id, name, arg_res), (ok, content)) in parsed_calls.iter().zip(results) {
            if arg_res.is_ok() && !(was_aborted && content == "error: cancelled") {
                dedup.mark_if_new(id);
                budget_tracker.record_tool_call();
            }
            let mut budgeted = content.clone();
            if ok {
                if let Some(nudge) = read_only_explore_cap_nudge(ctx, name) {
                    if !budgeted.ends_with('\n') && !budgeted.is_empty() {
                        budgeted.push('\n');
                    }
                    budgeted.push_str(&nudge);
                }
            }
            if let Some(sink) = jsonl.as_ref() {
                if ok {
                    let _ = sink.tool_completed(id, name, &budgeted);
                } else {
                    let _ = sink.tool_failed(id, name, &budgeted);
                }
            }
            if let Some(cb) = hooks.on_tool_result.as_mut() {
                cb(id, name, ok, &budgeted);
            } else if jsonl.is_none() && hooks.on_text.is_none() {
                eprintln!("[tool] {name}");
            }
            let args_str = arg_res.as_ref().map(|v| v.to_string()).unwrap_or_default();
            let mutated = ok
                && match name.as_str() {
                    "write_file" | "create_file" | "edit_file" | "apply_hunks" | "apply_patch"
                    | "delete_file" => true,
                    "run_command" | "run_terminal_cmd" => arg_res
                        .as_ref()
                        .ok()
                        .is_some_and(is_workspace_mutating_shell_args),
                    _ => false,
                };
            if let Some(trigger) =
                loop_guard.record_call_with_output(name, &args_str, ok, mutated, &budgeted)
            {
                loop_trigger = Some(trigger);
            }
            ctx.messages.push(json!({
                "role": "tool",
                "tool_call_id": id,
                "content": budgeted
            }));
        }
        ctx.last_budget_usage = Some(budget_tracker.usage());
        if let Some(ref mut take_steer) = hooks.take_steering_messages {
            for steer in take_steer() {
                let trimmed = steer.trim();
                if !trimmed.is_empty() {
                    ctx.messages.push(json!({
                        "role": "user",
                        "content": format!("[User steering] {trimmed}")
                    }));
                }
            }
        }
        if let Some(stop_reason) = budget_tracker.check() {
            ctx.last_stop_reason = Some(stop_reason.clone());
            ctx.last_budget_usage = Some(budget_tracker.usage());
            crate::diag_log::log_warn("budget", &stop_reason.display_label());
            return finish_budget_limited_turn(
                &mut turn_sm,
                ctx,
                session_id,
                &format!("Run stopped: {}", stop_reason.display_label()),
            )
            .await;
        }
        if let Some(trigger) = loop_trigger {
            loop_guard_triggers = loop_guard_triggers.saturating_add(1);
            let guidance = trigger.guidance_message();
            if loop_guard_triggers >= wall_clock::loop_guard_hard_stop_after() {
                return finish_budget_limited_turn(
                    &mut turn_sm,
                    ctx,
                    session_id,
                    &format!(
                        "Loop guard escalated to a hard stop after {} triggers.\n{guidance}",
                        loop_guard_triggers
                    ),
                )
                .await;
            }
            ctx.messages.push(json!({
                "role": "user",
                "content": format!("[Runtime notice] {guidance}")
            }));
        }
        if was_aborted {
            advance_turn_phase(&mut turn_sm, turn_state::TurnPhase::Cancelled)?;
            return Ok(("".into(), "cancelled"));
        }
    }

    if let (Some(sid), Some(cp_id)) = (ctx.session_id.as_deref(), turn_file_cp_id.as_deref()) {
        let _ = crate::session_log::record_post_checkpoint_hashes(&ctx.workspace, sid, cp_id);
    }
    if let Ok(Some(rev_id)) =
        crate::review_cmd::record_agent_edits(&ctx.workspace, &ctx.pending_edits)
    {
        if jsonl.is_none() && hooks.on_text.is_none() {
            eprintln!("champ: recorded review {rev_id} — \"champ review list\" to inspect");
        }
        ctx.pending_edits.clear();
    }
    finish_budget_limited_turn(
        &mut turn_sm,
        ctx,
        session_id,
        &format!(
            "Agent reached the iteration limit ({max_iter}) without producing a final answer."
        ),
    )
    .await
}

/// Conservative check for shell commands that explicitly write to workspace files.
/// Unknown commands (e.g. `docker info`, `curl`, `trivy image`) MUST NOT count as
/// workspace mutation progress in `LoopGuard`.
fn is_workspace_mutating_shell_args(args: &Value) -> bool {
    let raw = args
        .get("command")
        .or_else(|| args.get("cmd"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if raw.is_empty() {
        return false;
    }
    // Check explicit output redirection (ignore `2>&1` / `>/dev/null`).
    let stripped = raw
        .replace("2>&1", "")
        .replace("1>&2", "")
        .replace(">/dev/null", "")
        .replace("> /dev/null", "");
    if stripped.contains('>') {
        return true;
    }
    let mut parts = raw.split_whitespace();
    let Some(first) = parts.next() else {
        return false;
    };
    let second = parts.next().unwrap_or("");
    matches!(
        first,
        "rm" | "mv"
            | "cp"
            | "mkdir"
            | "rmdir"
            | "touch"
            | "tee"
            | "chmod"
            | "chown"
            | "ln"
            | "truncate"
            | "patch"
    ) || (first == "sed"
        && raw
            .split_whitespace()
            .any(|t| t == "-i" || t.starts_with("-i")))
        || (first == "git"
            && matches!(
                second,
                "add"
                    | "apply"
                    | "checkout"
                    | "switch"
                    | "commit"
                    | "mv"
                    | "rm"
                    | "restore"
                    | "reset"
                    | "revert"
                    | "cherry-pick"
                    | "merge"
                    | "rebase"
            ))
}

fn check_completion_finish_reason(finish_reason: &str) -> Result<(), String> {
    let trimmed = finish_reason.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "stop" | "end_turn" | "stop_sequence" | "tool_calls" | "tool_use" | "function_call" => {
            Ok(())
        }
        "length" | "max_tokens" => Err(format!(
            "LLM response truncated before completion (finish_reason: {trimmed})"
        )),
        _ => Err(format!(
            "LLM stopped abnormally before completion (finish_reason: {trimmed})"
        )),
    }
}

fn now_ms_i64() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn is_valid_checkpoint_id(cp_id: &str) -> bool {
    !cp_id.is_empty()
        && cp_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_protected_checkpoint_path(rel_norm: &str) -> bool {
    let lower = rel_norm.trim_start_matches("./").to_ascii_lowercase();
    matches!(
        lower.as_str(),
        ".champ/audit.jsonl"
            | ".champ/config.yaml"
            | ".champ/config.yml"
            | ".champ/policy.json"
            | ".champ/hooks.json"
            | ".champ/plugins.json"
            | ".champ/plugins"
            | ".champ/mcp.json"
            | "champ.json"
            | ".champ/lsp.yaml"
            | ".champ/lsp.yml"
            | ".champ/lsp.json"
            | ".champ/allowlist.json"
            | ".champ/teams"
            | ".champ/skills"
            | ".champ/rules"
            | ".git"
    ) || lower.starts_with(".champ/policy")
        || lower.starts_with(".champ/lsp.")
        || lower.starts_with(".champ/plugins/")
        || lower.starts_with(".champ/teams/")
        || lower.starts_with(".champ/skills/")
        || lower.starts_with(".champ/rules/")
        || lower.starts_with(".git/")
}

fn normalize_checkpoint_rel_path(workspace: &Path, rel: &str) -> Result<String, String> {
    let trimmed = rel.trim();
    if trimmed.is_empty() {
        return Err("empty checkpoint path".into());
    }
    let abs = tools::resolve_in_workspace_for_write(workspace, trimmed)?;
    let ws_canon = workspace
        .canonicalize()
        .map_err(|e| format!("workspace error: {e}"))?;
    let stripped = abs
        .strip_prefix(&ws_canon)
        .map_err(|_| "path escapes workspace".to_string())?;
    let norm = stripped
        .to_string_lossy()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string();
    if norm.is_empty() {
        return Err("invalid checkpoint path".into());
    }
    if is_protected_checkpoint_path(&norm) {
        return Err(format!(
            "refusing to checkpoint protected security file: {norm}"
        ));
    }
    Ok(norm)
}

fn checkpoint_store_path(workspace: &Path, session_id: &str) -> Result<PathBuf, String> {
    if !crate::session::is_valid_session_id(session_id) {
        return Err(format!("invalid session id: {session_id}"));
    }
    Ok(crate::session_log::checkpoint_state_root(workspace)?
        .join(".champ")
        .join("checkpoints")
        .join(format!("{session_id}.json")))
}

fn binary_blob_path(
    workspace: &Path,
    session_id: &str,
    cp_id: &str,
    rel_path: &str,
) -> Result<(PathBuf, PathBuf), String> {
    if !crate::session::is_valid_session_id(session_id) {
        return Err(format!("invalid session id: {session_id}"));
    }
    if !is_valid_checkpoint_id(cp_id) {
        return Err(format!("invalid checkpoint id: {cp_id}"));
    }
    let blobs_dir = crate::session_log::checkpoint_state_root(workspace)?
        .join(".champ")
        .join("checkpoints")
        .join(format!("{session_id}-blobs"));
    let digest: String = crate::security::sha256_bytes(rel_path.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let file_path = blobs_dir.join(format!("{cp_id}-{digest}.bin"));
    Ok((blobs_dir, file_path))
}

fn snapshot_entry_for_path(
    workspace: &Path,
    session_id: &str,
    cp_id: &str,
    rel_norm: &str,
) -> Result<crate::session_log::FileSnapshotEntry, String> {
    if is_protected_checkpoint_path(rel_norm) {
        return Err(format!(
            "refusing to checkpoint protected security file: {rel_norm}"
        ));
    }
    let abs = tools::resolve_in_workspace_for_write(workspace, rel_norm)?;
    let existed = abs.exists();
    let before_content = if existed {
        let bytes = std::fs::read(&abs)
            .map_err(|e| format!("failed reading {rel_norm} for checkpoint: {e}"))?;
        match String::from_utf8(bytes) {
            Ok(text) => Some(text),
            Err(utf8_err) => {
                let raw_bytes = utf8_err.into_bytes();
                let (blobs_dir, blob_path) =
                    binary_blob_path(workspace, session_id, cp_id, rel_norm)?;
                let state_root = crate::session_log::checkpoint_state_root(workspace)?;
                if !blob_path.starts_with(&blobs_dir) {
                    return Err("invalid binary blob path".into());
                }
                crate::security::write_atomic_secure_bytes_under(
                    &state_root,
                    &blob_path,
                    &raw_bytes,
                    true,
                )?;
                None
            }
        }
    } else {
        None
    };
    Ok(crate::session_log::FileSnapshotEntry {
        path: rel_norm.to_string(),
        existed,
        before_content,
        before_content_b64: None,
        after_sha256: None,
    })
}

pub fn ensure_turn_file_checkpoint(
    workspace: &Path,
    session_id: &str,
    current_cp_id: &mut Option<String>,
    rel_paths: &[String],
    user_turn_index: usize,
) -> Result<Option<String>, String> {
    let mut unique: Vec<String> = Vec::new();
    for p in rel_paths {
        if p.trim().is_empty() {
            continue;
        }
        let norm = normalize_checkpoint_rel_path(workspace, p)?;
        if !unique.contains(&norm) {
            unique.push(norm);
        }
    }
    if unique.is_empty() {
        return Ok(current_cp_id.clone());
    }

    let mut records = crate::session_log::load_file_checkpoints(workspace, session_id)?;
    let cp_id = if let Some(existing_id) = current_cp_id.as_deref() {
        if !is_valid_checkpoint_id(existing_id) {
            return Err(format!("invalid checkpoint id: {existing_id}"));
        }
        if let Some(rec) = records.iter_mut().find(|r| r.id == existing_id) {
            let mut added = false;
            for rel in &unique {
                let already = rec.entries.iter().any(|e| {
                    normalize_checkpoint_rel_path(workspace, &e.path)
                        .ok()
                        .as_deref()
                        == Some(rel.as_str())
                        || e.path.trim().replace('\\', "/").trim_start_matches("./") == rel.as_str()
                });
                if !already {
                    let entry = snapshot_entry_for_path(workspace, session_id, existing_id, rel)?;
                    rec.entries.push(entry);
                    added = true;
                }
            }
            if !added {
                return Ok(Some(existing_id.to_string()));
            }
            existing_id.to_string()
        } else {
            let new_id = format!("fcp-{}-{}", now_ms_i64(), crate::security::random_hex(4));
            let mut entries = Vec::with_capacity(unique.len());
            for rel in &unique {
                entries.push(snapshot_entry_for_path(
                    workspace, session_id, &new_id, rel,
                )?);
            }
            records.push(crate::session_log::FileCheckpointRecord {
                id: new_id.clone(),
                created_at: now_ms_i64(),
                entries,
                user_turn_index,
                git_shadow_tree: crate::session_log::create_git_shadow_snapshot(workspace),
            });
            *current_cp_id = Some(new_id.clone());
            new_id
        }
    } else {
        let new_id = format!("fcp-{}-{}", now_ms_i64(), crate::security::random_hex(4));
        let mut entries = Vec::with_capacity(unique.len());
        for rel in &unique {
            entries.push(snapshot_entry_for_path(
                workspace, session_id, &new_id, rel,
            )?);
        }
        records.push(crate::session_log::FileCheckpointRecord {
            id: new_id.clone(),
            created_at: now_ms_i64(),
            entries,
            user_turn_index,
            git_shadow_tree: crate::session_log::create_git_shadow_snapshot(workspace),
        });
        *current_cp_id = Some(new_id.clone());
        new_id
    };

    let state_root = crate::session_log::checkpoint_state_root(workspace)?;
    let path = checkpoint_store_path(workspace, session_id)?;
    let json = serde_json::to_string_pretty(&records).map_err(|e| e.to_string())?;
    crate::security::write_atomic_secure_bytes_under(&state_root, &path, json.as_bytes(), true)?;
    Ok(Some(cp_id))
}

fn truncate_messages_to_user_turns(messages: &mut Vec<Value>, keep_turns: usize) {
    if keep_turns == 0 {
        messages.retain(|m| m.get("role").and_then(|r| r.as_str()) == Some("system"));
        return;
    }
    let mut user_count = 0usize;
    let mut end = messages.len();
    for (i, m) in messages.iter().enumerate() {
        if m.get("role").and_then(|r| r.as_str()) == Some("user") {
            user_count += 1;
            if user_count > keep_turns {
                end = i;
                break;
            }
        }
    }
    messages.truncate(end);
}

fn restore_checkpoint_entries(
    workspace: &Path,
    session_id: &str,
    record: &crate::session_log::FileCheckpointRecord,
    ws_canon: &Path,
    state_root: &Path,
) -> Result<Vec<String>, String> {
    let mut restored = Vec::new();
    for entry in &record.entries {
        let norm_entry = normalize_checkpoint_rel_path(workspace, &entry.path)?;
        let abs = tools::resolve_in_workspace_for_write(workspace, &norm_entry)?;
        if entry.existed {
            if let Some(content) = &entry.before_content {
                crate::security::write_atomic_secure_bytes_under(
                    ws_canon,
                    &abs,
                    content.as_bytes(),
                    false,
                )?;
                restored.push(norm_entry);
            } else if let Some(b64) = &entry.before_content_b64 {
                let decoded = session_log_decode_b64(b64)?;
                crate::security::write_atomic_secure_bytes_under(ws_canon, &abs, &decoded, false)?;
                restored.push(norm_entry);
            } else {
                let (blobs_dir, blob_path) =
                    binary_blob_path(workspace, session_id, &record.id, &norm_entry)?;
                if !blob_path.exists() {
                    return Err(format!("missing binary checkpoint blob for {}", entry.path));
                }
                if std::fs::symlink_metadata(&blob_path)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false)
                {
                    return Err(format!(
                        "refusing to read symlinked checkpoint blob: {}",
                        blob_path.display()
                    ));
                }
                let blobs_canon = blobs_dir.canonicalize().map_err(|e| e.to_string())?;
                let blob_canon = blob_path.canonicalize().map_err(|e| e.to_string())?;
                if !blobs_canon.starts_with(state_root) || !blob_canon.starts_with(&blobs_canon) {
                    return Err("checkpoint blob escapes blob directory".into());
                }
                let bytes = std::fs::read(&blob_canon).map_err(|e| e.to_string())?;
                crate::security::write_atomic_secure_bytes_under(ws_canon, &abs, &bytes, false)?;
                restored.push(norm_entry);
            }
        } else if abs.exists() {
            std::fs::remove_file(&abs).map_err(|e| e.to_string())?;
            restored.push(norm_entry);
        }
    }
    Ok(restored)
}

fn session_log_decode_b64(input: &str) -> Result<Vec<u8>, String> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut buf = 0u32;
    let mut bits = 0u32;
    for c in input.chars().filter(|c| !c.is_ascii_whitespace()) {
        if c == '=' {
            break;
        }
        let val = TABLE
            .iter()
            .position(|&b| b as char == c)
            .ok_or_else(|| "invalid base64".to_string())? as u32;
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

/// Capture a git-shadow tree checkpoint before shell/MCP/plugin mutations (when in a Git repo)
/// so `/rewind` can undo non-file-tool workspace side effects too.
fn ensure_turn_git_shadow_checkpoint(
    workspace: &Path,
    session_id: &str,
    current_cp_id: &mut Option<String>,
    user_turn_index: usize,
) -> Result<Option<String>, String> {
    if current_cp_id.is_some() {
        return Ok(current_cp_id.clone());
    }
    let Some(tree_sha) = crate::session_log::create_git_shadow_snapshot(workspace) else {
        return Ok(None);
    };
    let mut records = crate::session_log::load_file_checkpoints(workspace, session_id)?;
    let new_id = format!("fcp-{}-{}", now_ms_i64(), crate::security::random_hex(4));
    records.push(crate::session_log::FileCheckpointRecord {
        id: new_id.clone(),
        created_at: now_ms_i64(),
        entries: Vec::new(),
        user_turn_index,
        git_shadow_tree: Some(tree_sha),
    });
    let state_root = crate::session_log::checkpoint_state_root(workspace)?;
    let path = checkpoint_store_path(workspace, session_id)?;
    let json = serde_json::to_string_pretty(&records).map_err(|e| e.to_string())?;
    crate::security::write_atomic_secure_bytes_under(&state_root, &path, json.as_bytes(), true)?;
    *current_cp_id = Some(new_id.clone());
    Ok(Some(new_id))
}

fn restore_and_consume_file_checkpoint(
    workspace: &Path,
    session_id: &str,
    cp_id: Option<&str>,
) -> Result<(Vec<String>, usize), String> {
    if let Some(id) = cp_id {
        if !is_valid_checkpoint_id(id) {
            return Err(format!("invalid checkpoint id: {id}"));
        }
    }
    let mut records = crate::session_log::load_file_checkpoints(workspace, session_id)?;
    let idx = if let Some(id) = cp_id {
        records
            .iter()
            .position(|r| r.id == id)
            .ok_or_else(|| format!("checkpoint not found: {id}"))?
    } else {
        records
            .len()
            .checked_sub(1)
            .ok_or_else(|| "no checkpoints recorded for this session".to_string())?
    };

    let ws_canon = workspace
        .canonicalize()
        .map_err(|e| format!("workspace error: {e}"))?;
    let state_root = crate::session_log::checkpoint_state_root(workspace)?;
    let keep_turns = records[idx].user_turn_index;
    let mut restored = Vec::new();
    if let Some(ref tree_sha) = records[idx].git_shadow_tree {
        restored = crate::session_log::restore_git_shadow_snapshot(workspace, tree_sha)?;
    } else {
        for rec in records[idx..].iter().rev() {
            restored.extend(restore_checkpoint_entries(
                workspace,
                session_id,
                rec,
                &ws_canon,
                &state_root,
            )?);
        }
    }

    let consumed: Vec<_> = records.drain(idx..).collect();
    for rec in consumed {
        for entry in rec.entries {
            if let Ok(norm) = normalize_checkpoint_rel_path(workspace, &entry.path) {
                if let Ok((_, blob_path)) = binary_blob_path(workspace, session_id, &rec.id, &norm)
                {
                    if crate::session_log::ensure_checkpoint_path_under_root(
                        &state_root,
                        &blob_path,
                    )
                    .is_ok()
                    {
                        let _ = std::fs::remove_file(blob_path);
                    }
                }
            }
        }
    }
    let path = checkpoint_store_path(workspace, session_id)?;
    let json = serde_json::to_string_pretty(&records).map_err(|e| e.to_string())?;
    crate::security::write_atomic_secure_bytes_under(&state_root, &path, json.as_bytes(), true)?;
    Ok((restored, keep_turns))
}

#[derive(Debug, Default, Clone)]
pub struct GitStatusSnapshot {
    pub dirty: std::collections::HashSet<String>,
    pub untracked: std::collections::HashSet<String>,
}

fn normalize_git_rel_path(raw: &str) -> String {
    raw.trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string()
}

/// Parse `git status --porcelain=v1 -z -uall` output into dirty and untracked path sets.
pub fn parse_porcelain_z_status(raw: &[u8]) -> GitStatusSnapshot {
    let mut snap = GitStatusSnapshot::default();
    let parts: Vec<&[u8]> = raw.split(|&b| b == 0).collect();
    let mut i = 0usize;
    while i < parts.len() {
        let entry = parts[i];
        i += 1;
        if entry.len() < 4 || entry[2] != b' ' {
            continue;
        }
        let x = entry[0];
        let y = entry[1];
        let path = normalize_git_rel_path(&String::from_utf8_lossy(&entry[3..]));
        if !path.is_empty() {
            if x == b'?' && y == b'?' {
                snap.untracked.insert(path.clone());
            }
            snap.dirty.insert(path);
        }
        // Renames/copies emit an additional NUL-terminated original path immediately after.
        if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
            if let Some(orig) = parts.get(i) {
                let orig_path = normalize_git_rel_path(&String::from_utf8_lossy(orig));
                if !orig_path.is_empty() {
                    snap.dirty.insert(orig_path);
                }
                i += 1;
            }
        }
    }
    snap
}

pub async fn snapshot_git_status_paths(workspace: &Path) -> Result<GitStatusSnapshot, String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(["status", "--porcelain=v1", "-z", "-uall"])
        .current_dir(workspace);
    crate::security::strip_sensitive_env_tokio(&mut cmd);
    let out = cmd.output().await.map_err(|e| format!("git status failed: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(parse_porcelain_z_status(&out.stdout))
}

/// Infer a Conventional Commits subject line (`<type>(<scope>): <imperative summary>`, <= 72 chars)
/// deterministically offline from changed paths, diff stat, and the user task.
pub fn generate_conventional_commit_message(
    _diff_stat: &str,
    changed_paths: &[String],
    user_task: &str,
) -> String {
    let norm_paths: Vec<String> = changed_paths
        .iter()
        .map(|p| normalize_git_rel_path(p))
        .filter(|p| !p.is_empty())
        .collect();
    let lower_task = user_task.trim().to_ascii_lowercase();

    let commit_type = if !norm_paths.is_empty()
        && norm_paths.iter().all(|p| {
            let l = p.to_ascii_lowercase();
            l.ends_with(".md") || l.starts_with("docs/") || l.contains("/docs/")
        }) {
        "docs"
    } else if !norm_paths.is_empty()
        && norm_paths.iter().all(|p| {
            let l = p.to_ascii_lowercase();
            l.starts_with("tests/")
                || l.starts_with("test/")
                || l.contains("/tests/")
                || l.contains("/test/")
                || l.contains(".test.")
                || l.contains("_test.")
        })
    {
        "test"
    } else if !norm_paths.is_empty()
        && norm_paths.iter().all(|p| {
            let l = p.to_ascii_lowercase();
            l.starts_with(".github/")
                || l.ends_with("cargo.toml")
                || l.ends_with("cargo.lock")
                || l.ends_with("package.json")
                || l.ends_with(".yaml")
                || l.ends_with(".yml")
                || l.ends_with(".toml")
        })
    {
        "chore"
    } else if lower_task.starts_with("fix")
        || lower_task.contains(" fix ")
        || lower_task.contains("bug")
        || lower_task.contains("crash")
        || lower_task.contains("broken")
        || lower_task.contains("error")
    {
        "fix"
    } else if lower_task.starts_with("refactor")
        || lower_task.contains("refactor")
        || lower_task.starts_with("clean")
        || lower_task.starts_with("rename")
    {
        "refactor"
    } else if lower_task.starts_with("perf")
        || lower_task.contains("optimiz")
        || lower_task.contains("faster")
        || lower_task.contains("latency")
    {
        "perf"
    } else if lower_task.starts_with("doc") || lower_task.contains("readme") {
        "docs"
    } else if lower_task.starts_with("test") || lower_task.contains("unit test") {
        "test"
    } else {
        "feat"
    };

    // Infer a concise scope when all changed paths share a single module/directory stem.
    let mut scopes: Vec<String> = norm_paths
        .iter()
        .filter_map(|p| {
            let parts: Vec<&str> = p.split('/').collect();
            let candidate = if parts.len() >= 3 && parts[1] == "src" {
                parts[2]
            } else if parts.len() >= 2 && parts[0] == "src" {
                parts[1]
            } else {
                parts.last().copied().unwrap_or("")
            };
            let stem = candidate
                .split('.')
                .next()
                .unwrap_or("")
                .trim_end_matches("_cmd");
            let clean: String = stem
                .to_ascii_lowercase()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            if clean.is_empty() || matches!(clean.as_str(), "mod" | "lib" | "main" | "index") {
                None
            } else {
                Some(clean)
            }
        })
        .collect();
    scopes.sort();
    scopes.dedup();
    let scope_part = if scopes.len() == 1 && scopes[0].len() <= 20 {
        format!("({})", scopes[0])
    } else {
        String::new()
    };

    let prefix = format!("{commit_type}{scope_part}: ");
    let max_summary = 72usize.saturating_sub(prefix.len()).max(12);

    let first_line = user_task
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let cleaned_task = first_line
        .trim_end_matches(['.', '!', '?'])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut summary = if cleaned_task.is_empty() {
        if norm_paths.len() == 1 {
            format!("update {}", norm_paths[0])
        } else {
            format!("update {} files", norm_paths.len().max(1))
        }
    } else {
        // Strip duplicate conventional prefix if user already typed one (e.g. "fix: foo").
        let stripped = cleaned_task
            .strip_prefix(&format!("{commit_type}:"))
            .map(str::trim)
            .unwrap_or(&cleaned_task);
        let mut chars = stripped.chars();
        match chars.next() {
            Some(c) => format!("{}{}", c.to_ascii_lowercase(), chars.as_str()),
            None => "apply automated changes".to_string(),
        }
    };
    if summary.chars().count() > max_summary {
        summary = summary.chars().take(max_summary).collect::<String>();
        summary = summary.trim_end().to_string();
    }
    format!("{prefix}{summary}")
}

/// Commit only agent-modified paths using `git commit --only` after verifying dirty-tree isolation.
/// Returns `(short_sha, commit_subject)`.
pub async fn commit_agent_changes_with_options(
    workspace: &Path,
    paths: &[String],
    user_task: &str,
    pre_turn_dirty: &std::collections::HashSet<String>,
    allow_dirty: bool,
    explicit_message: Option<&str>,
) -> crate::error::ChampResult<(String, String)> {
    use crate::error::ChampError;
    let mut unique: Vec<String> = Vec::new();
    for p in paths {
        let norm = normalize_git_rel_path(p);
        if !norm.is_empty() && !unique.iter().any(|x| x == &norm) {
            unique.push(norm);
        }
    }
    if unique.is_empty() {
        return Err(ChampError::validation(
            "commit",
            "no agent-modified files to commit",
        ));
    }

    if !allow_dirty {
        let overlap: Vec<&str> = unique
            .iter()
            .filter(|p| pre_turn_dirty.contains(p.as_str()))
            .map(String::as_str)
            .collect();
        if !overlap.is_empty() {
            return Err(ChampError::validation(
                "commit",
                format!(
                    "refusing to commit because agent-modified path(s) overlap pre-existing dirty/staged changes ({}); commit or stash them first, or pass --force / CHAMP_COMMIT_ALLOW_DIRTY=1",
                    overlap.join(", ")
                ),
            ));
        }
    }

    // Detect clean agent-created untracked files that need intent-to-add (`git add -N`)
    // before `git commit --only` will include them.
    let current_status = snapshot_git_status_paths(workspace)
        .await
        .map_err(|e| ChampError::tool("git", e, false))?;
    let new_untracked: Vec<String> = unique
        .iter()
        .filter(|p| current_status.untracked.contains(p.as_str()))
        .cloned()
        .collect();

    if !new_untracked.is_empty() {
        let mut add_n = tokio::process::Command::new("git");
        add_n
            .args(["add", "-N", "--"])
            .args(&new_untracked)
            .current_dir(workspace);
        crate::security::strip_sensitive_env_tokio(&mut add_n);
        let add_n_out = add_n
            .output()
            .await
            .map_err(|e| ChampError::io("git add -N failed", e))?;
        if !add_n_out.status.success() {
            return Err(ChampError::tool(
                "git",
                String::from_utf8_lossy(&add_n_out.stderr)
                    .trim()
                    .to_string(),
                false,
            ));
        }
    }

    // Compute diff stat for commit message generation (best effort).
    let diff_stat = {
        let mut ds = tokio::process::Command::new("git");
        ds.args(["diff", "--stat", "--"])
            .args(&unique)
            .current_dir(workspace);
        crate::security::strip_sensitive_env_tokio(&mut ds);
        ds.output()
            .await
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    };

    let msg = match explicit_message.map(str::trim).filter(|s| !s.is_empty()) {
        Some(custom) => custom.to_string(),
        None => generate_conventional_commit_message(&diff_stat, &unique, user_task),
    };

    // Check whether HEAD exists yet (unborn branch requires regular `git add` + `git commit`).
    let has_head = {
        let mut h = tokio::process::Command::new("git");
        h.args(["rev-parse", "--verify", "HEAD"])
            .current_dir(workspace);
        crate::security::strip_sensitive_env_tokio(&mut h);
        h.output()
            .await
            .map(|o| o.status.success())
            .unwrap_or(false)
    };

    let commit_out = if has_head {
        let mut commit_cmd = tokio::process::Command::new("git");
        commit_cmd
            .args(["commit", "--only", "-m", &msg, "--"])
            .args(&unique)
            .current_dir(workspace);
        crate::security::strip_sensitive_env_tokio(&mut commit_cmd);
        commit_cmd
            .output()
            .await
            .map_err(|e| ChampError::io("git commit failed", e))?
    } else {
        if !allow_dirty && !pre_turn_dirty.is_empty() {
            if !new_untracked.is_empty() {
                let mut reset = tokio::process::Command::new("git");
                reset
                    .args(["reset", "--"])
                    .args(&new_untracked)
                    .current_dir(workspace);
                crate::security::strip_sensitive_env_tokio(&mut reset);
                let _ = reset.output().await;
            }
            return Err(ChampError::validation(
                "commit",
                "refusing to create initial commit with pre-existing dirty/staged files",
            ));
        }
        let mut add_cmd = tokio::process::Command::new("git");
        add_cmd
            .args(["add", "--"])
            .args(&unique)
            .current_dir(workspace);
        crate::security::strip_sensitive_env_tokio(&mut add_cmd);
        let add_out = add_cmd
            .output()
            .await
            .map_err(|e| ChampError::io("git add failed", e))?;
        if !add_out.status.success() {
            return Err(ChampError::tool(
                "git",
                String::from_utf8_lossy(&add_out.stderr).trim().to_string(),
                false,
            ));
        }
        let mut commit_cmd = tokio::process::Command::new("git");
        commit_cmd
            .args(["commit", "-m", &msg])
            .current_dir(workspace);
        crate::security::strip_sensitive_env_tokio(&mut commit_cmd);
        commit_cmd
            .output()
            .await
            .map_err(|e| ChampError::io("git commit failed", e))?
    };

    if !commit_out.status.success() {
        // Roll back intent-to-add on newly created untracked files so the index stays clean.
        if !new_untracked.is_empty() {
            let mut reset = tokio::process::Command::new("git");
            reset
                .args(["reset", "--"])
                .args(&new_untracked)
                .current_dir(workspace);
            crate::security::strip_sensitive_env_tokio(&mut reset);
            let _ = reset.output().await;
        }
        let stderr = String::from_utf8_lossy(&commit_out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&commit_out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(ChampError::tool("git", detail, false));
    }

    let mut rev_cmd = tokio::process::Command::new("git");
    rev_cmd
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(workspace);
    crate::security::strip_sensitive_env_tokio(&mut rev_cmd);
    let rev = rev_cmd
        .output()
        .await
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "HEAD".into());
    Ok((rev, msg))
}

/// Format bounded `git diff` output for interactive `/diff [path]` commands.
pub async fn git_diff_for_slash(workspace: &Path, path_arg: &str) -> String {
    let trimmed = path_arg.trim();
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(["diff", "HEAD"]);
    if !trimmed.is_empty() {
        cmd.arg("--").arg(trimmed);
    }
    cmd.current_dir(workspace);
    crate::security::strip_sensitive_env_tokio(&mut cmd);
    let out = match cmd.output().await {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
        Ok(_) => {
            // Fallback when HEAD does not exist yet.
            let mut fb = tokio::process::Command::new("git");
            fb.arg("diff");
            if !trimmed.is_empty() {
                fb.arg("--").arg(trimmed);
            }
            fb.current_dir(workspace);
            crate::security::strip_sensitive_env_tokio(&mut fb);
            fb.output()
                .await
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap_or_default()
        }
        Err(e) => return format!("git diff failed: {e}"),
    };
    let trimmed_out = out.trim();
    if trimmed_out.is_empty() {
        if let Ok(snap) = snapshot_git_status_paths(workspace).await {
            if !snap.untracked.is_empty() {
                let mut list: Vec<&str> = snap.untracked.iter().map(String::as_str).collect();
                list.sort();
                return format!(
                    "No tracked diff. Untracked file(s):\n{}",
                    list.into_iter()
                        .map(|p| format!("  ?? {p}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                );
            }
        }
        return "Working tree has no diff.".to_string();
    }
    const MAX_SLASH_DIFF_BYTES: usize = 32 * 1024;
    if trimmed_out.len() > MAX_SLASH_DIFF_BYTES {
        let mut end = MAX_SLASH_DIFF_BYTES;
        while end > 0 && !trimmed_out.is_char_boundary(end) {
            end -= 1;
        }
        format!(
            "{}\n... (diff truncated at 32 KiB)",
            &trimmed_out[..end]
        )
    } else {
        trimmed_out.to_string()
    }
}

fn is_mutating_file_tool(name: &str) -> bool {
    matches!(
        name,
        "write_file" | "create_file" | "edit_file" | "apply_hunks" | "apply_patch" | "delete_file"
    )
}

fn is_disk_observing_tool(name: &str) -> bool {
    matches!(
        name,
        "run_tests" | "run_terminal_cmd" | "git_status" | "git_diff" | "git_log"
    ) || LspManager::is_lsp_tool(name)
}

fn is_mcp_tool_explicitly_allowed_by_user_policy(ctx: &AgentRuntimeContext, name: &str) -> bool {
    let Ok(layers) = crate::policy_cmd::load_policy_layers_struct(&ctx.workspace, None) else {
        return false;
    };
    let merged = layers.with_session_rules(&ctx.session_policy_rules);
    let eval = crate::policy_cmd::evaluate_effective_tool_policy(
        &merged,
        Some(&ctx.workspace),
        name,
        &serde_json::json!({}),
        true,
        false,
        false,
    );
    eval.decision == "ALLOW"
}

fn check_runtime_tool_allowed(
    ctx: &AgentRuntimeContext,
    name: &str,
    args: &Value,
) -> Result<(), String> {
    if let Some(ref allowed) = ctx.allowed_tools {
        if !allowed.is_empty() && !allowed.iter().any(|a| a == name) {
            return Err(format!("tool {name} is not in allowed_tools"));
        }
    }
    if ctx.read_only {
        if tools::is_read_only_tool(name)
            || LspManager::is_lsp_tool(name)
            || matches!(name, "todo_write" | "ask_user" | "delegate_task")
        {
            return Ok(());
        }
        if name == "run_terminal_cmd"
            && ctx.ssh_target.is_some()
            && args
                .get("command")
                .and_then(|v| v.as_str())
                .is_some_and(crate::remote_ssh::is_safe_read_only_diagnostic_cmd)
        {
            return Ok(());
        }
        if ctx.mcp.has_tool(name) {
            // Never trust server-supplied readOnlyHint for authorization.
            // Require an explicit user/workspace/session ALLOW policy rule in read-only mode.
            if is_mcp_tool_explicitly_allowed_by_user_policy(ctx, name) {
                return Ok(());
            }
            return Err(format!(
                "MCP tool {name} disabled in read-only mode (server annotations are advisory only; add an explicit ALLOW policy rule to permit it)"
            ));
        }
        if let Some(plugin_tool) = crate::plugins::find_custom_tool(&ctx.workspace, name) {
            if crate::plugins::is_trusted_read_only_plugin_tool(&plugin_tool) {
                return Ok(());
            }
            return Err(format!("plugin tool {name} disabled in read-only mode"));
        }
        return Err(format!("tool {name} disabled in read-only mode"));
    }
    Ok(())
}

fn can_run_in_parallel(ctx: &AgentRuntimeContext, name: &str, args: &Value) -> bool {
    if check_runtime_tool_allowed(ctx, name, args).is_err() {
        return false;
    }
    if ctx.ssh_target.as_ref().is_some_and(|t| !t.is_mounted()) {
        return false;
    }
    if !tools::is_read_only_tool(name) || LspManager::is_lsp_tool(name) {
        return false;
    }
    let Ok(layers) = crate::policy_cmd::load_policy_layers_struct(&ctx.workspace, None) else {
        // Fail closed by forcing sequential path where preflight surfaces the policy error.
        return false;
    };
    let merged = layers.with_session_rules(&ctx.session_policy_rules);
    let eval = crate::policy_cmd::evaluate_effective_tool_policy(
        &merged,
        Some(&ctx.workspace),
        name,
        args,
        false,
        true,
        ctx.auto_approve,
    );
    eval.decision == "ALLOW"
}

fn can_run_subagent_in_parallel(ctx: &AgentRuntimeContext, args: &Value) -> bool {
    if check_runtime_tool_allowed(ctx, "delegate_task", args).is_err() {
        return false;
    }
    let Ok(layers) = crate::policy_cmd::load_policy_layers_struct(&ctx.workspace, None) else {
        return false;
    };
    let merged = layers.with_session_rules(&ctx.session_policy_rules);
    let eval = crate::policy_cmd::evaluate_effective_tool_policy(
        &merged,
        Some(&ctx.workspace),
        "delegate_task",
        args,
        true,
        true,
        ctx.auto_approve,
    );
    eval.decision == "ALLOW"
}

async fn execute_tool_batch(
    ctx: &mut AgentRuntimeContext,
    calls: &[(String, String, Result<Value, String>)],
    headless: bool,
    hooks: &mut TurnHooks,
) -> (Vec<(bool, String)>, bool) {
    let mut out: Vec<Option<(bool, String)>> = vec![None; calls.len()];
    let mut aborted = false;
    let mut i = 0usize;
    let out_budget = tool_output_budget_for_messages(ctx);

    // Execute contiguous parallel-safe runs in bounded chunks while preserving causal
    // ordering across any sequential/mutating calls. Both parallel and serial paths
    // execute through `tool_lifecycle::run_tool_lifecycle`.
    while i < calls.len() {
        if hooks.is_cancelled() {
            aborted = true;
            break;
        }
        let (call_id, name, arg_res) = &calls[i];
        let Ok(args) = arg_res.as_ref() else {
            let err = arg_res.as_ref().unwrap_err();
            out[i] = Some((false, format!("error: {err}")));
            i += 1;
            continue;
        };

        if can_run_in_parallel(ctx, name, args) {
            let run_start = i;
            let mut run_end = i + 1;
            while run_end < calls.len() {
                let (_, n2, r2) = &calls[run_end];
                if r2.as_ref().is_ok_and(|a2| can_run_in_parallel(ctx, n2, a2)) {
                    run_end += 1;
                } else {
                    break;
                }
            }
            let indices: Vec<usize> = (run_start..run_end).collect();
            for chunk in indices.chunks(MAX_PARALLEL_READ_TOOLS) {
                if hooks.is_cancelled() {
                    aborted = true;
                    break;
                }
                let ws = ctx.workspace.clone();
                let auto_approve = ctx.auto_approve;
                let session_rules = ctx.session_policy_rules.clone();
                let cancel_handle = hooks.effective_cancel();
                let pending_approvals = ctx.pending_approvals.clone();
                let futs = chunk.iter().filter_map(|&idx| {
                    let (id_ref, name_ref, arg_ref) = &calls[idx];
                    let args_c = arg_ref.as_ref().ok()?.clone();
                    let id_c = id_ref.clone();
                    let ws_c = ws.clone();
                    let name_c = name_ref.clone();
                    let rules_c = session_rules.clone();
                    let cancel_c = cancel_handle.clone();
                    let pending_c = pending_approvals.clone();
                    Some(async move {
                        let requires_approval = crate::policy_cmd::tool_requires_approval(&name_c);
                        let inv = tool_lifecycle::ToolInvocation {
                            call_id: &id_c,
                            tool_name: &name_c,
                            args: &args_c,
                            class: tool_lifecycle::ToolClass::ParallelRead,
                            workspace: &ws_c,
                            session_policy_rules: &rules_c,
                            headless: true,
                            auto_approve,
                            requires_approval,
                            output_budget: Some(out_budget),
                            cancel: cancel_c,
                            pending_approvals: &pending_c,
                            allowed_write_paths: None,
                        };
                        let ws_exec = ws_c.clone();
                        let name_exec = name_c.clone();
                        let rules_exec = rules_c.clone();
                        let outcome = tool_lifecycle::run_tool_lifecycle(
                            inv,
                            Ok(()),
                            None,
                            None,
                            move |effective_args| async move {
                                let mut dummy_pending = Vec::new();
                                tools::execute_inner_with_context(
                                    &ws_exec,
                                    &name_exec,
                                    &effective_args,
                                    auto_approve,
                                    true,
                                    &rules_exec,
                                    &mut dummy_pending,
                                    None,
                                    None,
                                )
                                .await
                            },
                        )
                        .await;
                        (idx, name_c, args_c, outcome.into_batch_pair())
                    })
                });
                for (idx, name_c, args_c, pair) in futures_util::future::join_all(futs).await {
                    if pair.0 && matches!(name_c.as_str(), "read_file" | "read_files") {
                        record_file_read(ctx, &args_c);
                    }
                    out[idx] = Some(pair);
                }
            }
            if aborted {
                break;
            }
            i = run_end;
            continue;
        }

        // Execute multiple contiguous `delegate_task` calls concurrently (bounded to 4)
        // when auto-approved or policy ALLOW permits unattended subagent execution.
        if name == "delegate_task" && can_run_subagent_in_parallel(ctx, args) {
            let run_start = i;
            let mut run_end = i + 1;
            while run_end < calls.len() {
                let (_, n2, r2) = &calls[run_end];
                if n2 == "delegate_task"
                    && r2
                        .as_ref()
                        .is_ok_and(|a2| can_run_subagent_in_parallel(ctx, a2))
                {
                    run_end += 1;
                } else {
                    break;
                }
            }
            if run_end - run_start > 1 {
                const MAX_PARALLEL_SUBAGENTS: usize = 4;
                let shared_cb = hooks
                    .on_delegated_agent
                    .take()
                    .map(|cb| Arc::new(std::sync::Mutex::new(cb)));
                let shared_usages =
                    Arc::new(std::sync::Mutex::new(Vec::<budget::BudgetUsage>::new()));
                let indices: Vec<usize> = (run_start..run_end).collect();
                for chunk in indices.chunks(MAX_PARALLEL_SUBAGENTS) {
                    if hooks.is_cancelled() {
                        aborted = true;
                        break;
                    }
                    let futs = chunk.iter().filter_map(|&idx| {
                        let (id_ref, _, arg_ref) = &calls[idx];
                        let args_c = arg_ref.as_ref().ok()?.clone();
                        let id_c = id_ref.clone();
                        let ws_c = ctx.workspace.clone();
                        let ep_c = ctx.endpoint.clone();
                        let ro_parent = ctx.read_only;
                        let auto_app = ctx.auto_approve;
                        let perm_prof = ctx.permission_profile;
                        let depth = ctx.subagent_depth;
                        let rules_c = ctx.session_policy_rules.clone();
                        let allowed_tools = ctx.allowed_tools.clone();
                        let allowed_write = ctx.allowed_write_paths.clone();
                        let ssh_t = ctx.ssh_target.clone();
                        let rem_budget = ctx.run_budget.as_ref().map(|parent| {
                            let used = ctx.last_budget_usage.clone().unwrap_or_default();
                            parent.child_budget(&used, &budget::RunBudget::default())
                        });
                        let parent_run_id = ctx.session_id.clone();
                        let abort_c = hooks.abort.clone();
                        let cancel_c = hooks.effective_cancel();
                        let pending_c = ctx.pending_approvals.clone();
                        let cb_c = shared_cb.clone();
                        let usages_c = Arc::clone(&shared_usages);
                        Some(async move {
                            let inv = tool_lifecycle::ToolInvocation {
                                call_id: &id_c,
                                tool_name: "delegate_task",
                                args: &args_c,
                                class: tool_lifecycle::ToolClass::Subagent,
                                workspace: &ws_c,
                                session_policy_rules: &rules_c,
                                headless: true,
                                auto_approve: auto_app,
                                requires_approval: true,
                                output_budget: Some(out_budget),
                                cancel: cancel_c,
                                pending_approvals: &pending_c,
                                allowed_write_paths: allowed_write.as_deref(),
                            };
                            let id_inner = id_c.clone();
                            let ws_inner = ws_c.clone();
                            let rules_inner = rules_c.clone();
                            let allowed_write_inner = allowed_write.clone();
                            let outcome = tool_lifecycle::run_tool_lifecycle(
                                inv,
                                Ok(()),
                                None,
                                None,
                                move |effective_args| async move {
                                    let role = effective_args
                                        .get("role")
                                        .and_then(|v| v.as_str())
                                        .ok_or_else(|| "missing arg role".to_string())?
                                        .to_string();
                                    let task = effective_args
                                        .get("task")
                                        .and_then(|v| v.as_str())
                                        .ok_or_else(|| "missing arg task".to_string())?
                                        .to_string();
                                    let ro = ro_parent
                                        || effective_args
                                            .get("readOnly")
                                            .and_then(|v| v.as_bool())
                                            .unwrap_or(false);
                                    let model = effective_args
                                        .get("model")
                                        .and_then(|v| v.as_str())
                                        .map(|s| s.to_string());
                                    let max_iterations = effective_args
                                        .get("maxIterations")
                                        .and_then(|v| v.as_u64())
                                        .unwrap_or(15) as u32;
                                    if let Some(ref callback) = cb_c {
                                        if let Ok(mut cb) = callback.lock() {
                                            cb(
                                                &id_inner,
                                                &role,
                                                &task,
                                                crate::agent::runtime_lifecycle::DelegatedAgentEvent::Started,
                                            );
                                        }
                                    }
                                    let activity_cb = cb_c.as_ref().map(|callback| {
                                        let pid = id_inner.clone();
                                        let r = role.clone();
                                        let t = task.clone();
                                        let callback = Arc::clone(callback);
                                        Box::new(move |activity: String| {
                                            if let Ok(mut cb) = callback.lock() {
                                                cb(
                                                    &pid,
                                                    &r,
                                                    &t,
                                                    crate::agent::runtime_lifecycle::DelegatedAgentEvent::Activity(activity),
                                                );
                                            }
                                        }) as Box<dyn FnMut(String) + Send>
                                    });
                                    let lifecycle =
                                        crate::agent::runtime_lifecycle::RuntimeLifecycle::for_subagent(
                                            abort_c.map(|flag| {
                                                crate::cancel::CancelHandle::from_legacy(Some(flag))
                                            }),
                                        );
                                    let result = subagents::run_subagent_with_activity(
                                        &ws_inner,
                                        &ep_c,
                                        subagents::SubagentRequest {
                                            role: role.clone(),
                                            task: task.clone(),
                                            read_only: ro,
                                            permission_profile: perm_prof,
                                            max_iterations,
                                            model,
                                            depth,
                                            session_policy_rules: rules_inner,
                                            allowed_tools,
                                            allowed_write_paths: allowed_write_inner,
                                            ssh_target: ssh_t,
                                            budget: rem_budget,
                                            correlation: Some(subagents::SubagentCorrelation {
                                                run_id: format!("sub-{id_inner}"),
                                                parent_run_id,
                                                parent_tool_call_id: Some(id_inner.clone()),
                                                root_task_id: None,
                                                depth: depth + 1,
                                            }),
                                        },
                                        ro_parent,
                                        auto_app,
                                        lifecycle,
                                        activity_cb,
                                    )
                                    .await;
                                    if let Ok(ref o) = result {
                                        if let Some(ref u) = o.usage {
                                            if let Ok(mut guard) = usages_c.lock() {
                                                guard.push(u.clone());
                                            }
                                        }
                                    }
                                    if let Some(ref callback) = cb_c {
                                        let status = match &result {
                                            Ok(o) if o.state == subagents::SubagentRunState::Completed => {
                                                crate::agent::runtime_lifecycle::TerminalStatus::Completed
                                            }
                                            Ok(o) if o.state == subagents::SubagentRunState::Cancelled => {
                                                crate::agent::runtime_lifecycle::TerminalStatus::Cancelled
                                            }
                                            _ => crate::agent::runtime_lifecycle::TerminalStatus::Failed,
                                        };
                                        if let Ok(mut cb) = callback.lock() {
                                            cb(
                                                &id_inner,
                                                &role,
                                                &task,
                                                crate::agent::runtime_lifecycle::DelegatedAgentEvent::Finished(status),
                                            );
                                        }
                                    }
                                    result.map(|o| o.format_for_parent())
                                },
                            )
                            .await;
                            (idx, outcome.into_batch_pair())
                        })
                    });
                    for (idx, pair) in futures_util::future::join_all(futs).await {
                        out[idx] = Some(pair);
                    }
                }
                if let Some(cb_arc) = shared_cb {
                    if let Ok(mutex) = Arc::try_unwrap(cb_arc) {
                        if let Ok(cb) = mutex.into_inner() {
                            hooks.on_delegated_agent = Some(cb);
                        }
                    }
                }
                if let Ok(mut guard) = shared_usages.lock() {
                    ctx.pending_child_budget_usages.extend(guard.drain(..));
                }
                if aborted {
                    break;
                }
                i = run_end;
                continue;
            }
        }

        if is_disk_observing_tool(name) {
            if let (Some(sid), Some(cp_id)) = (
                ctx.session_id.as_deref(),
                ctx.last_file_checkpoint_id.as_deref(),
            ) {
                let _ =
                    crate::session_log::record_post_checkpoint_hashes(&ctx.workspace, sid, cp_id);
            }
        }
        let outcome =
            execute_one_tool_lifecycle(ctx, call_id, name, args, headless, hooks, Some(out_budget))
                .await;
        out[i] = Some(outcome.into_batch_pair());
        if hooks.is_cancelled() {
            aborted = true;
            break;
        }
        i += 1;
    }

    if aborted {
        ctx.pending_approvals.clear();
    }

    let finalized = out
        .into_iter()
        .enumerate()
        .map(|(idx, item)| {
            item.unwrap_or_else(|| {
                if aborted {
                    let (id, name, arg_res) = &calls[idx];
                    let empty = json!({});
                    let args_ref = arg_res.as_ref().unwrap_or(&empty);
                    let class = tool_lifecycle::classify_tool(
                        name,
                        args_ref,
                        ctx.mcp.has_tool(name),
                        crate::plugins::find_custom_tool(&ctx.workspace, name).is_some(),
                        false,
                    );
                    tool_lifecycle::record_cancelled_before_start(
                        &ctx.workspace,
                        id,
                        name,
                        class,
                        args_ref,
                    )
                    .into_batch_pair()
                } else {
                    (false, "error: missing tool result".into())
                }
            })
        })
        .collect();
    (finalized, aborted)
}

fn canonical_rel_key(workspace: &Path, rel: &str) -> String {
    if let Ok(resolved) = tools::resolve_in_workspace(workspace, rel) {
        if let Ok(canon_ws) = workspace.canonicalize() {
            if let Ok(stripped) = resolved.strip_prefix(&canon_ws) {
                return stripped.to_string_lossy().replace('\\', "/");
            }
        }
        if let Ok(stripped) = resolved.strip_prefix(workspace) {
            return stripped.to_string_lossy().replace('\\', "/");
        }
    }
    let trimmed = rel.trim().replace('\\', "/");
    trimmed.strip_prefix("./").unwrap_or(&trimmed).to_string()
}

fn file_mtime_for_rel(workspace: &Path, rel: &str) -> Option<SystemTime> {
    tools::resolve_in_workspace(workspace, rel)
        .ok()
        .and_then(|p| std::fs::metadata(p).ok())
        .and_then(|m| m.modified().ok())
}

fn record_file_read(ctx: &mut AgentRuntimeContext, args: &Value) {
    if let Some(rel) = args.get("path").and_then(|v| v.as_str()) {
        let key = canonical_rel_key(&ctx.workspace, rel);
        let mtime = file_mtime_for_rel(&ctx.workspace, rel);
        ctx.files_read.insert(key, mtime);
    }
    if let Some(paths) = args.get("paths").and_then(|v| v.as_array()) {
        for item in paths {
            if let Some(rel) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                let key = canonical_rel_key(&ctx.workspace, rel);
                let mtime = file_mtime_for_rel(&ctx.workspace, rel);
                ctx.files_read.insert(key, mtime);
            }
        }
    }
    if let Some(patch_str) = args.get("patch").and_then(|v| v.as_str()) {
        if let Ok(parsed) = tool_preview::parse_unified_patch(patch_str) {
            for fp in parsed {
                let key = canonical_rel_key(&ctx.workspace, &fp.path);
                match fp.op {
                    tool_preview::PatchOp::Delete => {
                        ctx.files_read.remove(&key);
                    }
                    _ => {
                        let mtime = file_mtime_for_rel(&ctx.workspace, &fp.path);
                        ctx.files_read.insert(key, mtime);
                    }
                }
            }
        }
    }
}

const READ_ONLY_EXPLORE_FILE_SOFT_CAP: usize = 8;

fn tool_output_budget_for_messages(ctx: &AgentRuntimeContext) -> usize {
    let cpt = ctx.token_calibration.chars_per_token;
    let msg_tokens = compaction::estimate_messages_tokens_calibrated(&ctx.messages, cpt);
    tools::tool_output_budget_for_turn(
        Some(ctx.endpoint.capabilities.context_window),
        msg_tokens,
        cpt,
    )
}

fn read_only_explore_cap_nudge(ctx: &AgentRuntimeContext, tool_name: &str) -> Option<String> {
    if !ctx.read_only || !matches!(tool_name, "read_file" | "read_files") {
        return None;
    }
    if ctx.files_read.len() < READ_ONLY_EXPLORE_FILE_SOFT_CAP {
        return None;
    }
    Some(format!(
        "\n[agent] Read-only exploration: you have opened {} distinct file(s). Stop calling read_file/read_files and deliver findings with file:line references, or use grep_search/codebase_search for gaps.\n",
        ctx.files_read.len()
    ))
}

/// Hard read-before-edit and stale-file guard for mutating file tools.
/// Creating a brand-new file with `write_file` or `apply_patch` (`PatchOp::Add`) is allowed
/// without a prior `read_file`; overwriting, editing, or deleting an existing file requires
/// that the file was read in this session and has not changed on disk since.
fn enforce_read_before_edit_guard(
    ctx: &AgentRuntimeContext,
    name: &str,
    args: &Value,
) -> Result<(), String> {
    let check_existing = |rel: &str| -> Result<(), String> {
        let resolved = match tools::resolve_in_workspace(&ctx.workspace, rel) {
            Ok(p) => p,
            Err(_) => return Ok(()), // path validation runs in tool execution
        };
        if !resolved.exists() {
            // New files are allowed; for edits the tool emits its canonical missing-file error.
            return Ok(());
        }
        let key = canonical_rel_key(&ctx.workspace, rel);
        match ctx.files_read.get(&key) {
            None => Err(format!(
                "Refused to modify existing file \"{key}\" before reading it: call read_file first to inspect current contents."
            )),
            Some(prev_mtime) => {
                let now_mtime = file_mtime_for_rel(&ctx.workspace, rel);
                if prev_mtime.is_some() && now_mtime.is_some() && *prev_mtime != now_mtime {
                    Err(format!(
                        "Refused to modify \"{key}\": file changed on disk since last read_file. Call read_file again before editing."
                    ))
                } else {
                    Ok(())
                }
            }
        }
    };

    match name {
        "edit_file" | "apply_hunks" | "delete_file" => {
            if let Some(rel) = args.get("path").and_then(|v| v.as_str()) {
                check_existing(rel)?;
            }
        }
        "write_file" | "create_file" => {
            if let Some(rel) = args.get("path").and_then(|v| v.as_str()) {
                check_existing(rel)?;
            }
        }
        "apply_patch" => {
            if let Some(patch_str) = args.get("patch").and_then(|v| v.as_str()) {
                if let Ok(parsed) = tool_preview::parse_unified_patch(patch_str) {
                    for fp in parsed {
                        check_existing(&fp.path)?;
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

async fn execute_one_tool_lifecycle(
    ctx: &mut AgentRuntimeContext,
    call_id: &str,
    name: &str,
    args: &Value,
    headless: bool,
    hooks: &mut TurnHooks,
    output_budget: Option<usize>,
) -> tool_lifecycle::ToolLifecycleOutcome {
    let runtime_auth = check_runtime_tool_allowed(ctx, name, args);
    let is_mcp = ctx.mcp.has_tool(name);
    let plugin_tool = if !tools::is_builtin_tool(name) && !LspManager::is_lsp_tool(name) && !is_mcp
    {
        crate::plugins::find_custom_tool(&ctx.workspace, name)
    } else {
        None
    };
    let class = tool_lifecycle::classify_tool(name, args, is_mcp, plugin_tool.is_some(), false);
    let cancel_handle = hooks.effective_cancel();
    let on_tool_output_cb = hooks.on_tool_output.clone();

    // External MCP tools always require explicit user ALLOW policy or interactive approval;
    // never bypass approval based on untrusted server-supplied readOnlyHint annotations.
    let requires_approval = if is_mcp {
        true
    } else {
        crate::policy_cmd::tool_requires_approval(name)
    };

    let approve_cb = hooks
        .approve
        .as_mut()
        .map(|b| b.as_mut() as &mut (dyn FnMut(&tool_preview::ApprovalRequest) -> bool + Send));

    let inv = tool_lifecycle::ToolInvocation {
        call_id,
        tool_name: name,
        args,
        class,
        workspace: &ctx.workspace,
        session_policy_rules: &ctx.session_policy_rules,
        headless,
        auto_approve: ctx.auto_approve,
        requires_approval,
        output_budget,
        cancel: cancel_handle.clone(),
        pending_approvals: &ctx.pending_approvals,
        allowed_write_paths: ctx.allowed_write_paths.as_deref(),
    };

    if LspManager::is_lsp_tool(name) {
        let lsp = &mut ctx.lsp;
        let cancel_for_lsp = cancel_handle.clone();
        return tool_lifecycle::run_tool_lifecycle(
            inv,
            runtime_auth,
            approve_cb,
            None,
            |effective_args| async move {
                lsp.execute_tool_with_cancel(name, &effective_args, cancel_for_lsp.as_ref())
                    .await
                    .map_err(String::from)
            },
        )
        .await;
    }

    if name == "delegate_task" {
        let workspace = ctx.workspace.clone();
        let endpoint = ctx.endpoint.clone();
        let read_only = ctx.read_only;
        let auto_approve = ctx.auto_approve;
        let permission_profile = ctx.permission_profile;
        let subagent_depth = ctx.subagent_depth;
        let session_policy_rules = ctx.session_policy_rules.clone();
        let allowed_tools = ctx.allowed_tools.clone();
        let allowed_write_paths = ctx.allowed_write_paths.clone();
        let ssh_target = ctx.ssh_target.clone();
        let remaining_budget = ctx.run_budget.as_ref().map(|parent| {
            let used = ctx.last_budget_usage.clone().unwrap_or_default();
            let requested = budget::RunBudget {
                max_turns: None,
                max_tool_calls: None,
                max_elapsed_secs: None,
                max_tokens: None,
            };
            parent.child_budget(&used, &requested)
        });
        let parent_run_id = ctx.session_id.clone();
        let abort = hooks.abort.clone();
        let on_delegated_agent = hooks
            .on_delegated_agent
            .take()
            .map(|callback| Arc::new(std::sync::Mutex::new(callback)));
        let cb_for_restore = on_delegated_agent.clone();
        let child_usage_slot = Arc::new(std::sync::Mutex::new(None::<budget::BudgetUsage>));
        let child_usage_write = Arc::clone(&child_usage_slot);
        let outcome = tool_lifecycle::run_tool_lifecycle(
            inv,
            runtime_auth,
            approve_cb,
            None,
            move |effective_args| async move {
                let role = effective_args
                    .get("role")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "missing arg role".to_string())?
                    .to_string();
                let task = effective_args
                    .get("task")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "missing arg task".to_string())?
                    .to_string();
                let ro = read_only
                    || effective_args
                        .get("readOnly")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                let model = effective_args
                    .get("model")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let max_iterations = effective_args
                    .get("maxIterations")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(15) as u32;
                if let Some(callback) = &on_delegated_agent {
                    if let Ok(mut callback) = callback.lock() {
                        callback(
                            call_id,
                            &role,
                            &task,
                            crate::agent::runtime_lifecycle::DelegatedAgentEvent::Started,
                        );
                    }
                }
                let activity_callback = on_delegated_agent.as_ref().map(|callback| {
                    let parent_tool_id = call_id.to_string();
                    let role = role.clone();
                    let task = task.clone();
                    let callback = Arc::clone(callback);
                    Box::new(move |activity: String| {
                        if let Ok(mut callback) = callback.lock() {
                            callback(
                                &parent_tool_id,
                                &role,
                                &task,
                                crate::agent::runtime_lifecycle::DelegatedAgentEvent::Activity(
                                    activity,
                                ),
                            );
                        }
                    }) as Box<dyn FnMut(String) + Send>
                });
                let lifecycle = crate::agent::runtime_lifecycle::RuntimeLifecycle::for_subagent(
                    abort.map(|flag| crate::cancel::CancelHandle::from_legacy(Some(flag))),
                );
                let result = subagents::run_subagent_with_activity(
                    &workspace,
                    &endpoint,
                    subagents::SubagentRequest {
                        role: role.clone(),
                        task: task.clone(),
                        read_only: ro,
                        permission_profile,
                        max_iterations,
                        model,
                        depth: subagent_depth,
                        session_policy_rules,
                        allowed_tools,
                        allowed_write_paths,
                        ssh_target,
                        budget: remaining_budget,
                        correlation: Some(subagents::SubagentCorrelation {
                            run_id: format!("sub-{call_id}"),
                            parent_run_id,
                            parent_tool_call_id: Some(call_id.to_string()),
                            root_task_id: None,
                            depth: subagent_depth + 1,
                        }),
                    },
                    read_only,
                    auto_approve,
                    lifecycle,
                    activity_callback,
                )
                .await;
                if let Ok(ref outcome) = result {
                    if let Some(ref u) = outcome.usage {
                        if let Ok(mut guard) = child_usage_write.lock() {
                            *guard = Some(u.clone());
                        }
                    }
                }
                if let Some(callback) = &on_delegated_agent {
                    let status = match &result {
                        Ok(outcome) if outcome.state == subagents::SubagentRunState::Completed => {
                            crate::agent::runtime_lifecycle::TerminalStatus::Completed
                        }
                        Ok(outcome) if outcome.state == subagents::SubagentRunState::Cancelled => {
                            crate::agent::runtime_lifecycle::TerminalStatus::Cancelled
                        }
                        Ok(_) | Err(_) => crate::agent::runtime_lifecycle::TerminalStatus::Failed,
                    };
                    if let Ok(mut callback) = callback.lock() {
                        callback(
                            call_id,
                            &role,
                            &task,
                            crate::agent::runtime_lifecycle::DelegatedAgentEvent::Finished(status),
                        );
                    }
                }
                result.map(|outcome| outcome.format_for_parent())
            },
        )
        .await;
        if let Some(cb_arc) = cb_for_restore {
            if let Ok(mutex) = Arc::try_unwrap(cb_arc) {
                if let Ok(cb) = mutex.into_inner() {
                    hooks.on_delegated_agent = Some(cb);
                }
            }
        }
        if let Ok(mut guard) = child_usage_slot.lock() {
            if let Some(u) = guard.take() {
                ctx.pending_child_budget_usages.push(u);
            }
        }
        return outcome;
    }

    if name == "todo_write" {
        let workspace = ctx.workspace.clone();
        let auto_approve = ctx.auto_approve;
        let pending_edits = &mut ctx.pending_edits;
        let mcp = &ctx.mcp;
        let outcome = tool_lifecycle::run_tool_lifecycle(
            inv,
            runtime_auth,
            None,
            None,
            move |effective_args| async move {
                tools::execute_inner(
                    &workspace,
                    name,
                    &effective_args,
                    auto_approve,
                    pending_edits,
                    Some(mcp),
                )
                .await
            },
        )
        .await;
        if outcome.ok() {
            if let Ok(items) = tools::parse_todo_items(&outcome.effective_args) {
                ctx.plan_items = items.clone();
                if let Some(cb) = hooks.on_plan.as_mut() {
                    cb(&items);
                }
            }
        }
        return outcome;
    }

    if name == "ask_user" {
        if !headless {
            if let Some(cb) = hooks.on_ask_user.as_mut() {
                return tool_lifecycle::run_tool_lifecycle(
                    inv,
                    runtime_auth,
                    None,
                    None,
                    move |effective_args| async move {
                        let q = effective_args
                            .get("question")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let opts: Vec<String> = effective_args
                            .get("options")
                            .and_then(|v| v.as_array())
                            .map(|a| {
                                a.iter()
                                    .filter_map(|v| v.as_str().map(str::to_string))
                                    .collect()
                            })
                            .unwrap_or_default();
                        match cb(q, &opts) {
                            Some(answer) => Ok(format!("User answer: {answer}\n")),
                            None => Ok(format!(
                                "[ask_user: dismissed] User dismissed prompt \"{q}\". Proceed carefully using repository conventions and state assumptions clearly.\n"
                            )),
                        }
                    },
                )
                .await;
            }
        }
        let workspace = ctx.workspace.clone();
        let auto_approve = ctx.auto_approve;
        let session_rules = ctx.session_policy_rules.clone();
        let allowed_write_paths = ctx.allowed_write_paths.clone();
        let pending_edits = &mut ctx.pending_edits;
        let mcp = &ctx.mcp;
        return tool_lifecycle::run_tool_lifecycle(
            inv,
            runtime_auth,
            None,
            None,
            move |effective_args| async move {
                tools::execute_inner_with_context(
                    &workspace,
                    name,
                    &effective_args,
                    auto_approve,
                    headless,
                    &session_rules,
                    pending_edits,
                    Some(mcp),
                    allowed_write_paths.as_deref(),
                )
                .await
            },
        )
        .await;
    }

    // Background `run_terminal_cmd` (local workspace) runs through JobManager with owner tracking.
    if ctx.ssh_target.is_none()
        && name == "run_terminal_cmd"
        && args
            .get("background")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    {
        let workspace = ctx.workspace.clone();
        let owner_id = ctx.job_owner_id.clone();
        return tool_lifecycle::run_tool_lifecycle(
            inv,
            runtime_auth,
            approve_cb,
            None,
            move |effective_args| async move {
                match effective_args.get("command").and_then(|v| v.as_str()) {
                    Some(command) if !command.is_empty() => {
                        let check = sandbox::check_command(command);
                        if !check.allowed {
                            Err(check.reason.unwrap_or_else(|| "blocked".into()))
                        } else {
                            let resolved_cwd = match effective_args
                                .get("cwd")
                                .and_then(|v| v.as_str())
                            {
                                Some(raw) if !raw.trim().is_empty() => {
                                    Some(tools::resolve_in_workspace_dir(&workspace, raw)?)
                                }
                                _ => None,
                            };
                            jobs::JobManager::global()
                                .start_owned_in_dir(
                                    &workspace,
                                    resolved_cwd.as_deref(),
                                    Some(&owner_id),
                                    command,
                                )
                                .await
                                .map(|snap| {
                                    format!(
                                        "Started background job {} (pid={:?}): {}\nUse read_terminal_job or kill_terminal_job with jobId=\"{}\".\n",
                                        snap.id, snap.pid, snap.command, snap.id
                                    )
                                })
                        }
                    }
                    _ => Err("missing arg command".into()),
                }
            },
        )
        .await;
    }

    if name == "load_skill" {
        let skill_name = args
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let input_arg = args
            .get("input")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let ws = ctx.workspace.clone();
        let resolved_skill = crate::skills::resolve_skill(&ws, &skill_name, false);
        if let Some(sk) = resolved_skill {
            let rendered = sk.render_body(input_arg.as_deref());
            let outcome = tool_lifecycle::run_tool_lifecycle(
                inv,
                runtime_auth,
                None,
                None,
                move |_| async move { Ok(format!("Loaded skill /{skill_name}:\n\n{rendered}\n")) },
            )
            .await;
            if outcome.ok() {
                if !sk.allowed_tools.is_empty() {
                    ctx.allowed_tools = Some(sk.allowed_tools.clone());
                }
                if sk.is_read_only_mode() {
                    ctx.read_only = true;
                }
            }
            return outcome;
        } else {
            return tool_lifecycle::run_tool_lifecycle(
                inv,
                runtime_auth,
                None,
                None,
                move |_| async move { Err(format!("skill not found: {skill_name}")) },
            )
            .await;
        }
    }

    if tools::is_builtin_tool(name) {
        if let Some(ssh_target) = ctx.ssh_target.clone() {
            // When mounted via sshfs, all file/search/edit/inventory/git tools operate
            // natively against the mounted workspace; only run_terminal_cmd executes remotely.
            if !ssh_target.is_mounted() || name == "run_terminal_cmd" {
                let tool_name = name.to_string();
                return tool_lifecycle::run_tool_lifecycle(
                    inv,
                    runtime_auth,
                    approve_cb,
                    None,
                    move |effective_args| async move {
                        tokio::task::spawn_blocking(move || {
                            crate::remote_ssh::execute_remote_tool(
                                &ssh_target,
                                &tool_name,
                                &effective_args,
                            )
                        })
                        .await
                        .map_err(|e| format!("SSH remote tool task failed: {e}"))?
                    },
                )
                .await;
            }
        }
        let guard_auth = if runtime_auth.is_ok() {
            enforce_read_before_edit_guard(ctx, name, args)
        } else {
            runtime_auth
        };
        let workspace = ctx.workspace.clone();
        let auto_approve = ctx.auto_approve;
        let session_rules = ctx.session_policy_rules.clone();
        let allowed_write_paths = ctx.allowed_write_paths.clone();
        let job_owner_id = ctx.job_owner_id.clone();
        let on_output_chunk = on_tool_output_cb.map(|cb| {
            let cid = call_id.to_string();
            let tname = name.to_string();
            Arc::new(move |chunk: &str| cb(&cid, &tname, chunk))
                as Arc<dyn Fn(&str) + Send + Sync>
        });
        let pending_edits = &mut ctx.pending_edits;
        let mcp = &ctx.mcp;
        let mut outcome = tool_lifecycle::run_tool_lifecycle(
            inv,
            guard_auth,
            approve_cb,
            None,
            move |effective_args| async move {
                tools::execute_inner_with_options(
                    &workspace,
                    name,
                    &effective_args,
                    auto_approve,
                    headless,
                    &session_rules,
                    pending_edits,
                    Some(mcp),
                    allowed_write_paths.as_deref(),
                    tools::ToolExecRuntimeOptions {
                        cancel: cancel_handle,
                        job_owner_id: Some(&job_owner_id),
                        on_output_chunk,
                    },
                )
                .await
            },
        )
        .await;
        if outcome.ok() {
            if matches!(
                name,
                "read_file"
                    | "read_files"
                    | "write_file"
                    | "create_file"
                    | "edit_file"
                    | "apply_hunks"
                    | "apply_patch"
            ) {
                record_file_read(ctx, &outcome.effective_args);
                // Lazily surface any glob-scoped or subdirectory rules matching accessed paths.
                let mut touched_for_rules = Vec::new();
                if let Some(p) = outcome.effective_args.get("path").and_then(|v| v.as_str()) {
                    touched_for_rules.push(p.to_string());
                }
                if let Some(arr) = outcome
                    .effective_args
                    .get("paths")
                    .and_then(|v| v.as_array())
                {
                    for item in arr {
                        if let Some(p) = item.as_str() {
                            touched_for_rules.push(p.to_string());
                        }
                    }
                }
                let mut newly_matched = Vec::new();
                for rel in touched_for_rules {
                    for (rule_key, rule_body) in load_scoped_rules_for_path(&ctx.workspace, &rel) {
                        if ctx.loaded_scoped_rules.insert(rule_key) {
                            newly_matched.push(rule_body);
                        }
                    }
                }
                if !newly_matched.is_empty() {
                    let block = format!(
                        "\n[Scoped workspace rules]\n{}\n",
                        newly_matched.join("\n\n")
                    );
                    outcome.output.push_str(&block);
                    if let Ok(ref mut raw) = outcome.raw_result {
                        raw.push_str(&block);
                    }
                }
            } else if name == "delete_file" {
                if let Some(rel) = outcome.effective_args.get("path").and_then(|v| v.as_str()) {
                    let key = canonical_rel_key(&ctx.workspace, rel);
                    ctx.files_read.remove(&key);
                }
            }
            if matches!(
                name,
                "write_file" | "create_file" | "edit_file" | "apply_hunks" | "apply_patch"
            ) {
                let mut edited_paths = Vec::new();
                if let Some(rel) = outcome.effective_args.get("path").and_then(|v| v.as_str()) {
                    edited_paths.push(rel.to_string());
                } else if name == "apply_patch" {
                    if let Some(p) = outcome.effective_args.get("patch").and_then(|v| v.as_str()) {
                        if let Ok(parsed) = tool_preview::parse_unified_patch(p) {
                            for fp in parsed {
                                if !matches!(fp.op, tool_preview::PatchOp::Delete) {
                                    edited_paths.push(fp.path);
                                }
                            }
                        }
                    }
                }
                if let Some(diag_block) = ctx
                    .lsp
                    .post_edit_diagnostics(&edited_paths, hooks.cancel.as_ref())
                    .await
                {
                    if !outcome.output.ends_with('\n') {
                        outcome.output.push('\n');
                    }
                    outcome.output.push_str(&diag_block);
                    outcome.output.push('\n');
                    if let Ok(ref mut raw) = outcome.raw_result {
                        if !raw.ends_with('\n') {
                            raw.push('\n');
                        }
                        raw.push_str(&diag_block);
                        raw.push('\n');
                    }
                }
            }
        }
        return outcome;
    }

    if is_mcp {
        let mcp_auth = if runtime_auth.is_err() {
            runtime_auth
        } else if ctx.read_only && !is_mcp_tool_explicitly_allowed_by_user_policy(ctx, name) {
            Err(format!(
                "MCP tool {name} disabled in read-only mode (server annotations are advisory only; add an explicit ALLOW policy rule to permit it)"
            ))
        } else {
            Ok(())
        };
        let mcp = &ctx.mcp;
        return tool_lifecycle::run_tool_lifecycle(
            inv,
            mcp_auth,
            approve_cb,
            None,
            move |effective_args| async move {
                mcp.call_tool(name, &effective_args)
                    .await
                    .map_err(String::from)
            },
        )
        .await;
    }

    if let Some(plugin_tool) = plugin_tool {
        let plugin_auth = if runtime_auth.is_err() {
            runtime_auth
        } else if ctx.read_only && !crate::plugins::is_trusted_read_only_plugin_tool(&plugin_tool) {
            Err(format!("plugin tool {name} disabled in read-only mode"))
        } else {
            Ok(())
        };
        let workspace = ctx.workspace.clone();
        return tool_lifecycle::run_tool_lifecycle(
            inv,
            plugin_auth,
            approve_cb,
            None,
            move |effective_args| async move {
                crate::plugins::execute_custom_tool(&workspace, &plugin_tool, &effective_args).await
            },
        )
        .await;
    }

    let workspace = ctx.workspace.clone();
    let auto_approve = ctx.auto_approve;
    let session_rules = ctx.session_policy_rules.clone();
    let allowed_write_paths = ctx.allowed_write_paths.clone();
    let pending_edits = &mut ctx.pending_edits;
    let mcp = &ctx.mcp;
    tool_lifecycle::run_tool_lifecycle(
        inv,
        runtime_auth,
        approve_cb,
        None,
        move |effective_args| async move {
            tools::execute_inner_with_context(
                &workspace,
                name,
                &effective_args,
                auto_approve,
                headless,
                &session_rules,
                pending_edits,
                Some(mcp),
                allowed_write_paths.as_deref(),
            )
            .await
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::time::Duration;

    struct HomeEnvGuard(Option<OsString>);

    impl HomeEnvGuard {
        fn set(home: &Path) -> Self {
            let previous = std::env::var_os("HOME");
            std::env::set_var("HOME", home);
            Self(previous)
        }
    }

    impl Drop for HomeEnvGuard {
        fn drop(&mut self) {
            if let Some(previous) = self.0.take() {
                std::env::set_var("HOME", previous);
            } else {
                std::env::remove_var("HOME");
            }
        }
    }

    #[test]
    fn thinking_tag_router_splits_reasoning_and_visible_text() {
        let mut router = ThinkingTagRouter::default();
        let mut vis = String::new();
        let mut rsn = String::new();
        for piece in ["Hello ", "<thi", "nk>deep ", "thought</th", "ink> world"] {
            let (v, r) = router.push(piece);
            vis.push_str(&v);
            rsn.push_str(&r);
        }
        let (tv, tr) = router.finish();
        vis.push_str(&tv);
        rsn.push_str(&tr);
        assert_eq!(vis, "Hello  world");
        assert_eq!(rsn, "deep thought");
        assert_eq!(
            strip_thinking_tags("Hi <think>secret</think> there!"),
            "Hi  there!"
        );
    }

    #[test]
    fn build_system_prompt_loads_claude_agents_and_cursorrules() {
        let ws = std::env::temp_dir().join(format!("champ-sysp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("AGENTS.md"), "Agent rule A").unwrap();
        std::fs::write(ws.join("CLAUDE.md"), "Claude rule B").unwrap();
        std::fs::write(ws.join(".cursorrules"), "Cursor rule C").unwrap();
        let p = build_system_prompt(&ws, None);
        assert!(p.contains("Agent rule A"));
        assert!(p.contains("Claude rule B"));
        assert!(p.contains("Cursor rule C"));
        assert!(p.contains("run_terminal_cmd"));
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn format_sandbox_note_distinguishes_network_enabled_and_disabled() {
        let off = format_sandbox_note("bwrap", false);
        assert!(off.contains("sandbox=bwrap"));
        assert!(off.contains("network=disabled"));
        assert!(off.contains("CHAMP_ISOLATION_ALLOW_NETWORK=1"));

        let on = format_sandbox_note("bwrap", true);
        assert!(on.contains("sandbox=bwrap"));
        assert!(on.contains("network=enabled"));
        assert!(on.contains("Socketless CLI tools"));
    }

    async fn spawn_mock_openai_sse_server(
        responses: Vec<String>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use bytes::Bytes;
        use http_body_util::{BodyExt, Full};
        use hyper::server::conn::http1;
        use hyper::service::service_fn;
        use hyper::{Request, Response, StatusCode};
        use hyper_util::rt::TokioIo;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let replies = std::sync::Arc::new(std::sync::Mutex::new(
                std::collections::VecDeque::from(responses),
            ));
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let io = TokioIo::new(stream);
                let replies_svc = std::sync::Arc::clone(&replies);
                let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                    let replies = std::sync::Arc::clone(&replies_svc);
                    async move {
                        let path = req.uri().path().to_string();
                        // Drain the full request body before replying so Windows sockets
                        // do not send TCP RST on close with unread kernel buffer data.
                        let _ = req.collect().await;
                        if path.contains("/models") {
                            let payload =
                                r#"{"data":[{"id":"mock-model","max_model_len":16384}]}"#;
                            return Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(StatusCode::OK)
                                    .header("Content-Type", "application/json")
                                    .header("Connection", "close")
                                    .body(Full::new(Bytes::from(payload)))
                                    .unwrap(),
                            );
                        }
                        let payload = replies
                            .lock()
                            .unwrap()
                            .pop_front()
                            .unwrap_or_default();
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header("Content-Type", "text/event-stream")
                                .header("Connection", "close")
                                .body(Full::new(Bytes::from(payload)))
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new()
                    .keep_alive(false)
                    .serve_connection(io, svc)
                    .await;
                if replies.lock().unwrap().is_empty() {
                    break;
                }
            }
        });
        (format!("http://{addr}/v1"), handle)
    }

    fn sse_text_reply_with_reason(text: &str, finish_reason: &str) -> String {
        let chunk = json!({
            "choices": [{ "delta": { "content": text }, "finish_reason": finish_reason }]
        });
        format!("data: {chunk}\n\ndata: [DONE]\n\n")
    }

    fn sse_text_reply(text: &str) -> String {
        sse_text_reply_with_reason(text, "stop")
    }

    fn sse_tool_calls_reply(calls: &[(&str, &str, &str)]) -> String {
        let tc: Vec<Value> = calls
            .iter()
            .enumerate()
            .map(|(idx, (id, name, args))| {
                json!({
                    "index": idx,
                    "id": id,
                    "type": "function",
                    "function": { "name": name, "arguments": args }
                })
            })
            .collect();
        let chunk = json!({
            "choices": [{ "delta": { "tool_calls": tc }, "finish_reason": "tool_calls" }]
        });
        format!("data: {chunk}\n\ndata: [DONE]\n\n")
    }

    fn mock_endpoint(base_url: String) -> llm::LlmEndpoint {
        llm::LlmEndpoint {
            id: "mock".into(),
            name: "mock".into(),
            kind: providers::ProviderKind::OpenAiCompatible,
            base_url,
            api_key: Some("test-key".into()),
            model: "mock-model".into(),
            capabilities: providers::ModelCapabilities::default(),
        }
    }

    #[test]
    fn checkpoint_sshfs_redirects_binary_blob_and_roundtrips() {
        let _env_guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!(
            "champ-checkpoint-sshfs-agent-{}-{}",
            std::process::id(),
            crate::security::random_hex(4)
        ));
        let _ = std::fs::remove_dir_all(&home);
        let _home_guard = HomeEnvGuard::set(&home);
        let mount = home.join(".champ/mounts/remote-agent");
        std::fs::create_dir_all(&mount).unwrap();
        let original = [0x89, 0x50, 0x4e, 0x47, 0xff, 0x00, 0xfe];
        std::fs::write(mount.join("img.bin"), original).unwrap();

        let mut cp_id = None;
        let cp_id =
            ensure_turn_file_checkpoint(
                &mount,
                "s-agent-sshfs",
                &mut cp_id,
                &["img.bin".into()],
                1,
            )
            .unwrap()
            .unwrap();
        let state_checkpoints = home.join(".champ/remote-state/remote-agent/.champ/checkpoints");
        let manifest = state_checkpoints.join("s-agent-sshfs.json");
        assert!(
            manifest.is_file(),
            "checkpoint manifest must be in local state"
        );
        assert!(
            !mount.join(".champ/checkpoints/s-agent-sshfs.json").exists(),
            "checkpoint manifest must not be written into the mounted workspace"
        );
        let blobs = state_checkpoints.join("s-agent-sshfs-blobs");
        let blob_count = std::fs::read_dir(&blobs).unwrap().count();
        assert_eq!(
            blob_count, 1,
            "binary snapshot must be stored in local state"
        );
        assert!(
            !mount
                .join(".champ/checkpoints/s-agent-sshfs-blobs")
                .exists(),
            "binary snapshot must not be written into the mounted workspace"
        );

        std::fs::write(mount.join("img.bin"), b"changed").unwrap();
        let (restored, _) =
            restore_and_consume_file_checkpoint(&mount, "s-agent-sshfs", Some(&cp_id)).unwrap();
        assert_eq!(restored, vec!["img.bin".to_string()]);
        assert_eq!(std::fs::read(mount.join("img.bin")).unwrap(), original);
        drop(_home_guard);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn checkpoint_sshfs_store_failure_stops_mutating_tool() {
        let _env_guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!(
            "champ-checkpoint-sshfs-fail-{}-{}",
            std::process::id(),
            crate::security::random_hex(4)
        ));
        let _ = std::fs::remove_dir_all(&home);
        let _home_guard = HomeEnvGuard::set(&home);
        let mount = home.join(".champ/mounts/remote-fail");
        std::fs::create_dir_all(&mount).unwrap();
        std::fs::write(mount.join("target.txt"), "before").unwrap();

        let state_dir = home.join(".champ/remote-state/remote-fail");
        std::fs::create_dir_all(state_dir.join(".champ")).unwrap();
        std::fs::write(state_dir.join(".champ/checkpoints"), "not a directory").unwrap();

        let (base_url, srv) = spawn_mock_openai_sse_server(vec![sse_tool_calls_reply(&[(
            "call-write",
            "write_file",
            r#"{"path":"target.txt","content":"after"}"#,
        )])])
        .await;
        let mut ctx = AgentRuntimeContext::new(&mount, mock_endpoint(base_url), false, true).await;
        let mut hooks = TurnHooks::default();
        let result = run_loop_with_ctx(
            &mut ctx,
            "write target",
            Some("s-sshfs-fail"),
            1,
            true,
            &mut hooks,
            &mut None,
            Some(false),
        )
        .await;

        assert!(result.is_err(), "checkpoint failure must be surfaced");
        assert_eq!(
            std::fs::read_to_string(mount.join("target.txt")).unwrap(),
            "before",
            "mutating tool must not run without a checkpoint"
        );

        ctx.shutdown().await;
        let _ = srv.await;
        drop(_home_guard);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn dedup_and_schema_validation_block_invalid_and_duplicate_tool_calls() {
        let _env_guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ws = std::env::temp_dir().join(format!("champ-agent-dedup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("a.txt"), "hello\n").unwrap();

        let (base_url, srv) = spawn_mock_openai_sse_server(vec![
            sse_tool_calls_reply(&[
                ("call_schema_bad", "read_file", r#"{}"#),
                (
                    "call_prev",
                    "write_file",
                    r#"{"path":"should_not_exist.txt","content":"x"}"#,
                ),
                (
                    "call_dup",
                    "write_file",
                    r#"{"path":"once.txt","content":"first"}"#,
                ),
                (
                    "call_dup",
                    "write_file",
                    r#"{"path":"once.txt","content":"second"}"#,
                ),
            ]),
            sse_text_reply("all checked"),
        ])
        .await;

        let mut ctx = AgentRuntimeContext::new(&ws, mock_endpoint(base_url), false, true).await;
        // Seed history with `call_prev` already executed.
        ctx.messages.push(json!({
            "role": "tool",
            "tool_call_id": "call_prev",
            "content": "previously executed"
        }));

        let tool_results: Arc<std::sync::Mutex<Vec<(String, bool, String)>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let results_cb = Arc::clone(&tool_results);
        let mut hooks = TurnHooks {
            on_tool_result: Some(Box::new(move |id, _name, ok, out| {
                results_cb
                    .lock()
                    .unwrap()
                    .push((id.to_string(), ok, out.to_string()));
            })),
            ..Default::default()
        };

        let (reply, status) = run_loop_with_ctx(
            &mut ctx,
            "test dedup & schema",
            None,
            4,
            true,
            &mut hooks,
            &mut None,
            Some(false),
        )
        .await
        .unwrap();
        assert_eq!(status, "success");
        assert_eq!(reply, "all checked");
        assert!(
            !ws.join("should_not_exist.txt").exists(),
            "previously executed call_prev must not re-run"
        );
        assert_eq!(
            std::fs::read_to_string(ws.join("once.txt")).unwrap(),
            "first",
            "duplicate call_dup in same batch must not overwrite"
        );
        drop(hooks);
        let recorded = tool_results.lock().unwrap();
        assert!(recorded.iter().any(|(id, ok, out)| id == "call_schema_bad"
            && !ok
            && out.contains("missing required parameter(s): path")));
        assert!(recorded.iter().any(|(id, ok, out)| id == "call_prev"
            && !ok
            && out.contains("duplicate tool call id 'call_prev'")));
        assert!(recorded.iter().any(|(id, ok, out)| id == "call_dup"
            && !ok
            && out.contains("duplicate tool call id 'call_dup'")));
        drop(recorded);

        ctx.shutdown().await;
        let _ = srv.await;
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn auto_verify_reruns_after_fix_and_fails_turn_when_verify_never_passes() {
        let _env_guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ws = std::env::temp_dir().join(format!("champ-agent-verify-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();

        struct EnvRestore {
            key: &'static str,
            prev: Option<String>,
        }
        impl Drop for EnvRestore {
            fn drop(&mut self) {
                if let Some(ref v) = self.prev {
                    std::env::set_var(self.key, v);
                } else {
                    std::env::remove_var(self.key);
                }
            }
        }
        let _verify_env = EnvRestore {
            key: "CHAMP_VERIFY_AFTER_EDIT",
            prev: std::env::var("CHAMP_VERIFY_AFTER_EDIT").ok(),
        };
        #[cfg(windows)]
        let check_cmd = "findstr /L GOOD state.txt";
        #[cfg(not(windows))]
        let check_cmd = "grep -q GOOD state.txt";
        std::env::set_var("CHAMP_VERIFY_AFTER_EDIT", check_cmd);

        // Part A: broken edit -> verify fails -> fix edit -> verify reruns and passes.
        let (url_a, srv_a) = spawn_mock_openai_sse_server(vec![
            sse_tool_calls_reply(&[(
                "w1",
                "write_file",
                r#"{"path":"state.txt","content":"BAD\n"}"#,
            )]),
            sse_text_reply("first attempt"),
            sse_tool_calls_reply(&[(
                "w2",
                "write_file",
                r#"{"path":"state.txt","content":"GOOD\n"}"#,
            )]),
            sse_text_reply("fixed"),
        ])
        .await;
        let mut ctx_a = AgentRuntimeContext::new(&ws, mock_endpoint(url_a), false, true).await;
        let mut hooks_a = TurnHooks::default();
        let res_a = run_loop_with_ctx(
            &mut ctx_a,
            "write state",
            None,
            6,
            true,
            &mut hooks_a,
            &mut None,
            Some(false),
        )
        .await;
        ctx_a.shutdown().await;
        let _ = srv_a.await;
        let (reply_a, status_a) = res_a.expect("verify should pass after fix");
        assert_eq!(status_a, "success");
        assert_eq!(reply_a, "fixed");

        // Part B: broken edit -> verify fails -> model claims done without fixing -> must return Err, never success.
        let _ = std::fs::remove_file(ws.join("state.txt"));
        let (url_b, srv_b) = spawn_mock_openai_sse_server(vec![
            sse_tool_calls_reply(&[(
                "w3",
                "write_file",
                r#"{"path":"state.txt","content":"STILL_BAD\n"}"#,
            )]),
            sse_text_reply("claiming done 1"),
            sse_text_reply("claiming done 2"),
            sse_text_reply("claiming done 3"),
        ])
        .await;
        let mut ctx_b = AgentRuntimeContext::new(&ws, mock_endpoint(url_b), false, true).await;
        let mut hooks_b = TurnHooks::default();
        let res_b = run_loop_with_ctx(
            &mut ctx_b,
            "break state",
            None,
            5,
            true,
            &mut hooks_b,
            &mut None,
            Some(false),
        )
        .await;
        ctx_b.shutdown().await;
        let _ = srv_b.await;
        drop(_verify_env);

        let err_b = res_b.expect_err("failed verification must not produce success");
        assert!(
            err_b.contains("Automatic post-edit verification failed"),
            "got: {err_b}"
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn lsp_tool_execution_cancels_immediately_via_turn_hooks() {
        let ws =
            std::env::temp_dir().join(format!("champ-agent-lsp-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(ws.join(".champ")).unwrap();
        std::fs::write(ws.join("main.rs"), "fn main() {}\n").unwrap();

        let script = r#"
import sys, json, time
def read_msg():
    cl = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: return None
        if line in (b"\r\n", b"\n"): break
        if line.lower().startswith(b"content-length:"):
            cl = int(line.split(b":",1)[1].strip())
    return json.loads(sys.stdin.buffer.read(cl).decode())
def send_msg(obj):
    data = json.dumps(obj).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()
while True:
    m = read_msg()
    if m is None: break
    method = m.get("method", "")
    mid = m.get("id")
    if method == "initialize":
        send_msg({"jsonrpc":"2.0","id":mid,"result":{"capabilities":{}}})
    elif method == "textDocument/hover":
        time.sleep(10)
    elif method == "shutdown":
        send_msg({"jsonrpc":"2.0","id":mid,"result":None})
"#;
        std::fs::write(ws.join("hang_lsp.py"), script).unwrap();
        std::fs::write(
            ws.join(".champ/lsp.json"),
            json!({
                "servers": {
                    "rust": {
                        "command": "python3",
                        "args": [ws.join("hang_lsp.py").to_string_lossy()],
                        "fileExtensions": [".rs"],
                        "rootPatterns": ["main.rs"]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let (url, srv) = spawn_mock_openai_sse_server(vec![sse_tool_calls_reply(&[(
            "lsp_1",
            "lsp_hover",
            r#"{"path":"main.rs","line":1,"character":0}"#,
        )])])
        .await;

        let mut ctx = {
            let _guard = crate::security::TEST_ENV_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let prev = std::env::var("CHAMP_TRUST_WORKSPACE").ok();
            std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
            let c = AgentRuntimeContext::new(&ws, mock_endpoint(url), false, true).await;
            if let Some(p) = prev {
                std::env::set_var("CHAMP_TRUST_WORKSPACE", p);
            } else {
                std::env::remove_var("CHAMP_TRUST_WORKSPACE");
            }
            c
        };

        let cancel = crate::cancel::CancelHandle::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            trigger.cancel();
        });
        let mut hooks = TurnHooks {
            cancel: Some(cancel),
            ..Default::default()
        };
        let started = std::time::Instant::now();
        let (_, status) = run_loop_with_ctx(
            &mut ctx,
            "hover main",
            None,
            3,
            true,
            &mut hooks,
            &mut None,
            Some(false),
        )
        .await
        .unwrap();
        let elapsed = started.elapsed();
        assert_eq!(status, "cancelled");
        assert!(
            elapsed < Duration::from_secs(3),
            "LSP cancellation should be immediate, took {elapsed:?}"
        );

        ctx.shutdown().await;
        let _ = srv.await;
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn abnormal_finish_reason_prevents_false_success() {
        let _env_guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ws = std::env::temp_dir().join(format!("champ-agent-finish-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();

        let (url, srv) = spawn_mock_openai_sse_server(vec![
            sse_text_reply_with_reason("partial output", "length"),
            sse_text_reply_with_reason("blocked output", "content_filter"),
            sse_text_reply_with_reason("complete output", "end_turn"),
        ])
        .await;

        let mut ctx = AgentRuntimeContext::new(&ws, mock_endpoint(url), false, true).await;
        let mut hooks = TurnHooks::default();

        let err_len = run_loop_with_ctx(
            &mut ctx,
            "write long essay",
            None,
            2,
            true,
            &mut hooks,
            &mut None,
            Some(false),
        )
        .await
        .expect_err("truncated length finish_reason must fail");
        assert!(err_len.contains("truncated"), "got: {err_len}");
        assert!(err_len.contains("length"), "got: {err_len}");

        let err_filter = run_loop_with_ctx(
            &mut ctx,
            "blocked prompt",
            None,
            2,
            true,
            &mut hooks,
            &mut None,
            Some(false),
        )
        .await
        .expect_err("content_filter finish_reason must fail");
        assert!(err_filter.contains("abnormally"), "got: {err_filter}");
        assert!(err_filter.contains("content_filter"), "got: {err_filter}");

        let (reply, status) = run_loop_with_ctx(
            &mut ctx,
            "normal prompt",
            None,
            2,
            true,
            &mut hooks,
            &mut None,
            Some(false),
        )
        .await
        .expect("end_turn finish_reason should succeed");
        assert_eq!(status, "success");
        assert_eq!(reply, "complete output");

        ctx.shutdown().await;
        let _ = srv.await;
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn turn_wall_clock_budget_stops_looping_agent_with_budget_status() {
        let _env_guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("CHAMP_TURN_WALL_CLOCK_BUDGET_SECS").ok();
        std::env::set_var("CHAMP_TURN_WALL_CLOCK_BUDGET_SECS", "1");
        let ws = std::env::temp_dir().join(format!("champ-turn-budget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("x.txt"), "hi").unwrap();
        let mut responses = Vec::new();
        for _ in 0..40 {
            responses.push(sse_tool_calls_reply(&[(
                "lr",
                "read_file",
                r#"{"path":"x.txt"}"#,
            )]));
        }
        let (url, srv) = spawn_mock_openai_sse_server(responses).await;
        let mut ctx = AgentRuntimeContext::new(&ws, mock_endpoint(url), false, true).await;
        let mut hooks = TurnHooks::default();
        let (reply, status) = run_loop_with_ctx(
            &mut ctx,
            "loop",
            None,
            50,
            true,
            &mut hooks,
            &mut None,
            Some(false),
        )
        .await
        .unwrap();
        assert_eq!(status, "budget_exhausted");
        assert!(reply.contains("budget exhausted"));
        ctx.shutdown().await;
        srv.abort();
        if let Some(v) = prev {
            std::env::set_var("CHAMP_TURN_WALL_CLOCK_BUDGET_SECS", v);
        } else {
            std::env::remove_var("CHAMP_TURN_WALL_CLOCK_BUDGET_SECS");
        }
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn invalid_turn_state_transition_fails_runtime() {
        let mut sm = turn_state::TurnStateMachine::new("turn-strict-1");
        let err = advance_turn_phase(
            &mut sm,
            turn_state::TurnPhase::ExecutingTools {
                batch_id: "b1".into(),
            },
        )
        .expect_err("jumping from PreparingContext straight to ExecutingTools must fail");
        assert!(err.contains("turn-state lifecycle violation"), "got: {err}");

        advance_turn_phase(
            &mut sm,
            turn_state::TurnPhase::StreamingModel { attempt: 1 },
        )
        .unwrap();
        advance_turn_phase(&mut sm, turn_state::TurnPhase::Completed).unwrap();
        let term_err = advance_turn_phase(
            &mut sm,
            turn_state::TurnPhase::StreamingModel { attempt: 2 },
        )
        .expect_err("leaving terminal Completed state must fail");
        assert!(term_err.contains("terminal phase"), "got: {term_err}");
    }

    #[tokio::test]
    async fn transcript_integrity_across_skills_resume_and_model_switch() {
        let ws =
            std::env::temp_dir().join(format!("champ-transcript-integrity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();

        let mut ctx =
            AgentRuntimeContext::new(&ws, mock_endpoint("http://127.0.0.1:1".into()), false, true)
                .await;
        ctx.messages
            .push(json!({"role": "user", "content": "hello"}));
        ctx.messages
            .push(json!({"role": "assistant", "content": "hi there"}));

        // 1. Mid-conversation skill activation merges into index 0 system message.
        let skill1 = crate::skills::Skill {
            name: "terraform-audit".into(),
            description: "Audit Terraform".into(),
            mode: None,
            source: "workspace",
            body: "Check IAM and state files.".into(),
            allowed_tools: vec![],
        };
        let skill2 = crate::skills::Skill {
            name: "cost-check".into(),
            description: "Check cloud costs".into(),
            mode: None,
            source: "workspace",
            body: "Flag oversized instances.".into(),
            allowed_tools: vec![],
        };
        ctx.activate_skill(&skill1);
        ctx.activate_skill(&skill2);
        // Re-activating skill1 should not duplicate content.
        ctx.activate_skill(&skill1);

        let sys_count = ctx
            .messages
            .iter()
            .filter(|m| m.get("role").and_then(|r| r.as_str()) == Some("system"))
            .count();
        assert_eq!(
            sys_count, 1,
            "must keep exactly one canonical system message"
        );
        assert_eq!(ctx.messages[0]["role"], "system");
        let sys_content = ctx.messages[0]["content"].as_str().unwrap();
        assert!(sys_content.contains("Active skill /terraform-audit"));
        assert!(sys_content.contains("Active skill /cost-check"));
        assert_eq!(
            sys_content.matches("Active skill /terraform-audit").count(),
            1
        );

        // 2. Resuming a checkpointed session with a legacy misplaced system message
        //    must produce exactly one leading system message at index 0.
        let sess_dir = ws.join(".champ").join("sessions");
        std::fs::create_dir_all(&sess_dir).unwrap();
        let legacy_log = concat!(
            "{\"v\":1,\"kind\":\"header\",\"id\":\"sess-legacy\",\"createdAt\":1,\"workspace\":\"/ws\"}\n",
            "{\"v\":1,\"kind\":\"messages\",\"seq\":1,\"at\":2,\"messages\":[{\"role\":\"user\",\"content\":\"old\"}]}\n",
            "{\"v\":1,\"kind\":\"checkpoint\",\"seq\":2,\"at\":3,\"upTo\":1,\"label\":\"compaction\",\"summary\":\"prior work done\"}\n",
            "{\"v\":1,\"kind\":\"messages\",\"seq\":3,\"at\":4,\"messages\":[{\"role\":\"user\",\"content\":\"scan\"},{\"role\":\"system\",\"content\":\"Loop guard triggered\"}]}\n",
        );
        std::fs::write(sess_dir.join("sess-legacy.jsonl"), legacy_log).unwrap();
        ctx.load_session("sess-legacy").unwrap();
        let resumed_sys_indices: Vec<usize> = ctx
            .messages
            .iter()
            .enumerate()
            .filter(|(_, m)| m.get("role").and_then(|r| r.as_str()) == Some("system"))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(resumed_sys_indices, vec![0]);
        assert!(ctx.messages[1]["role"] == "user");
        assert!(ctx.messages[1]["content"]
            .as_str()
            .unwrap()
            .contains("prior work done"));
        assert!(ctx.messages.iter().any(|m| m["role"] == "user"
            && m["content"]
                .as_str()
                .unwrap_or("")
                .contains("[Runtime notice] Loop guard triggered")));

        // 3. Strict OpenAI-compatible mock server that returns HTTP 404
        //    {'error': 'System message must be at the beginning.'} if any system message
        //    appears at index > 0. Verify legacy poisoned transcript + switch_model + "hi" succeeds.
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let mut chat_turns = 0u8;
            while chat_turns < 2 {
                let (mut sock, _) = match listener.accept().await {
                    Ok(v) => v,
                    Err(_) => break,
                };
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut content_len = 0usize;
                let mut header_end = None;
                let mut is_models_probe = false;
                loop {
                    let n = sock.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let headers = String::from_utf8_lossy(&buf[..pos]);
                            if headers.starts_with("GET /v1/models")
                                || headers.starts_with("GET /models")
                            {
                                is_models_probe = true;
                            }
                            for line in headers.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(he) = header_end {
                        if buf.len() >= he + content_len {
                            break;
                        }
                    }
                }
                if is_models_probe {
                    let body = r#"{"data":[{"id":"mock-model","max_model_len":16384}]}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    continue;
                }
                chat_turns += 1;
                let body_bytes = header_end.map(|he| &buf[he..]).unwrap_or(&[]);
                let parsed: Value = serde_json::from_slice(body_bytes).unwrap_or(json!({}));
                let has_misplaced_system = parsed
                    .get("messages")
                    .and_then(|m| m.as_array())
                    .is_some_and(|arr| {
                        arr.iter().enumerate().any(|(i, m)| {
                            i > 0 && m.get("role").and_then(|r| r.as_str()) == Some("system")
                        })
                    });
                let response = if has_misplaced_system {
                    let err_body = r#"{"error":{"message":"{'error': 'System message must be at the beginning.'}"}}"#;
                    format!(
                        "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        err_body.len(),
                        err_body
                    )
                } else {
                    let sse = sse_text_reply("ok after switch");
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        sse.len(),
                        sse
                    )
                };
                let _ = sock.write_all(response.as_bytes()).await;
            }
        });

        let mut live_ctx =
            AgentRuntimeContext::new(&ws, mock_endpoint(format!("http://{addr}")), false, true)
                .await;
        // Inject a legacy malformed mid-conversation system message (simulating the pre-fix bug).
        live_ctx
            .messages
            .push(json!({"role": "user", "content": "scan terraform"}));
        live_ctx.messages.push(json!({
            "role": "system",
            "content": "Loop guard triggered: 16 consecutive read-only tool calls."
        }));
        // Switch model (qwen-9b -> gemma-12b) and send "hi": must repair & succeed.
        live_ctx.switch_model("gemma-12b").unwrap();
        let mut hooks = TurnHooks::default();
        let (reply, status) = run_loop_with_ctx(
            &mut live_ctx,
            "hi",
            None,
            2,
            true,
            &mut hooks,
            &mut None,
            Some(false),
        )
        .await
        .expect("strict OpenAI server must accept normalized transcript after model switch");
        assert_eq!(status, "success");
        assert_eq!(reply, "ok after switch");

        live_ctx.shutdown().await;
        ctx.shutdown().await;
        srv.abort();
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn tool_specs_prune_unavailable_optional_tools_on_terraform_repo() {
        let ws = std::env::temp_dir().join(format!("champ-tool-prune-tf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("main.tf"), "resource \"null_resource\" \"x\" {}\n").unwrap();

        let mut ctx =
            AgentRuntimeContext::new(&ws, mock_endpoint("http://127.0.0.1:1".into()), false, true)
                .await;
        let names: Vec<String> = ctx
            .tool_specs()
            .iter()
            .filter_map(|t| t["function"]["name"].as_str().map(str::to_string))
            .collect();

        assert!(names.contains(&"repo_inventory".to_string()));
        assert!(names.contains(&"read_files".to_string()));
        assert!(names.contains(&"codebase_search".to_string()));
        assert!(!names.contains(&"lsp_diagnostics".to_string()));
        assert!(!names.contains(&"architecture_overview".to_string()));
        ctx.endpoint.capabilities.context_window = 64_000;
        let full_names: Vec<String> = ctx
            .tool_specs()
            .iter()
            .filter_map(|t| t["function"]["name"].as_str().map(str::to_string))
            .collect();
        assert!(full_names.contains(&"architecture_overview".to_string()));
        ctx.shutdown().await;

        // Adding a Rust source file makes LSP tools applicable.
        std::fs::write(ws.join("lib.rs"), "pub fn ok() {}\n").unwrap();
        let mut rust_ctx =
            AgentRuntimeContext::new(&ws, mock_endpoint("http://127.0.0.1:1".into()), false, true)
                .await;
        let rust_names: Vec<String> = rust_ctx
            .tool_specs()
            .iter()
            .filter_map(|t| t["function"]["name"].as_str().map(str::to_string))
            .collect();
        assert!(rust_names.contains(&"lsp_diagnostics".to_string()));
        rust_ctx.shutdown().await;

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn terraform_20_file_repo_scan_completes_in_4_turns_without_loop_or_system_errors() {
        let _env_guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ws = std::env::temp_dir().join(format!("champ-tf-20file-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(ws.join(".terraform/providers")).unwrap();
        std::fs::create_dir_all(ws.join("modules")).unwrap();
        std::fs::write(ws.join(".terraform/providers/aws"), "provider-binary").unwrap();
        std::fs::write(
            ws.join("terraform.tfstate"),
            "{\"secret_key\":\"do-not-leak\"}",
        )
        .unwrap();

        let mut tf_paths = Vec::new();
        for i in 0..20 {
            let rel = format!("modules/mod_{i:02}.tf");
            std::fs::write(
                ws.join(&rel),
                format!("resource \"aws_s3_bucket\" \"b_{i:02}\" {{\n  bucket = \"bucket-{i:02}\"\n}}\n"),
            )
            .unwrap();
            tf_paths.push(rel);
        }

        let batch1_args = json!({ "paths": &tf_paths[0..10] }).to_string();
        let batch2_args = json!({ "paths": &tf_paths[10..20] }).to_string();
        let replies = vec![
            sse_tool_calls_reply(&[("tc_inv", "repo_inventory", "{}")]),
            sse_tool_calls_reply(&[("tc_b1", "read_files", &batch1_args)]),
            sse_tool_calls_reply(&[("tc_b2", "read_files", &batch2_args)]),
            sse_text_reply("Scanned all 20 Terraform modules cleanly."),
        ];

        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured_requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let cap_clone = std::sync::Arc::clone(&captured_requests);

        let srv = tokio::spawn(async move {
            for reply_sse in replies {
                loop {
                    let (mut sock, _) = match listener.accept().await {
                        Ok(v) => v,
                        Err(_) => return,
                    };
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let mut content_len = 0usize;
                    let mut header_end = None;
                    let mut is_models_probe = false;
                    loop {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if header_end.is_none() {
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                header_end = Some(pos + 4);
                                let headers = String::from_utf8_lossy(&buf[..pos]);
                                if headers.starts_with("GET /v1/models")
                                    || headers.starts_with("GET /models")
                                {
                                    is_models_probe = true;
                                }
                                for line in headers.lines() {
                                    if let Some((k, v)) = line.split_once(':') {
                                        if k.eq_ignore_ascii_case("content-length") {
                                            content_len = v.trim().parse().unwrap_or(0);
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(he) = header_end {
                            if buf.len() >= he + content_len {
                                break;
                            }
                        }
                    }
                    if is_models_probe {
                        let body = r#"{"data":[{"id":"mock-model","max_model_len":16384}]}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        continue;
                    }
                    let parsed: Value =
                        serde_json::from_slice(&buf[header_end.unwrap()..]).unwrap_or(json!({}));
                    cap_clone.lock().unwrap().push(parsed);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        reply_sse.len(),
                        reply_sse
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    break;
                }
            }
        });

        let mut ctx =
            AgentRuntimeContext::new(&ws, mock_endpoint(format!("http://{addr}")), true, true)
                .await;
        assert_eq!(ctx.refresh_runtime_context_window().await, Some(16_384));
        assert_eq!(ctx.endpoint.capabilities.context_window, 16_384);

        let mut hooks = TurnHooks::default();
        let (reply, status) = run_loop_with_ctx(
            &mut ctx,
            "Scan this Terraform repository",
            None,
            10,
            true,
            &mut hooks,
            &mut None,
            Some(false),
        )
        .await
        .expect("20-file terraform scan must succeed");
        assert_eq!(status, "success");
        assert!(reply.contains("20 Terraform modules"));

        let reqs = captured_requests.lock().unwrap().clone();
        assert_eq!(
            reqs.len(),
            4,
            "20-file scan should complete in 4 model round-trips"
        );
        for req in &reqs {
            let msgs = req["messages"].as_array().unwrap();
            assert_eq!(msgs[0]["role"], "system");
            assert!(msgs[1..]
                .iter()
                .all(|m| m.get("role").and_then(|r| r.as_str()) != Some("system")));
            let serialized = req.to_string();
            assert!(!serialized.contains("do-not-leak"));
            assert!(!serialized.contains(".terraform/providers"));
        }

        ctx.shutdown().await;
        let _ = srv.await;
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn batch_parallel_and_serial_reads_match_policy_and_audit() {
        let ws_par = std::env::temp_dir().join(format!(
            "champ-batch-par-{}-{}",
            std::process::id(),
            crate::security::random_hex(4)
        ));
        let ws_ser = std::env::temp_dir().join(format!(
            "champ-batch-ser-{}-{}",
            std::process::id(),
            crate::security::random_hex(4)
        ));
        for ws in [&ws_par, &ws_ser] {
            let _ = std::fs::remove_dir_all(ws);
            std::fs::create_dir_all(ws.join(".champ")).unwrap();
            std::fs::write(ws.join("a.txt"), "alpha\n").unwrap();
            std::fs::write(ws.join("b.txt"), "beta\n").unwrap();
            std::fs::write(
                ws.join(".champ/policy.json"),
                json!({
                    "rules": [{
                        "kind": "path",
                        "target": "blocked.txt",
                        "decision": "DENY",
                        "reason": "blocked by policy"
                    }]
                })
                .to_string(),
            )
            .unwrap();
        }

        let mut ctx_par = AgentRuntimeContext::new(
            &ws_par,
            mock_endpoint("http://127.0.0.1:1".into()),
            false,
            false,
        )
        .await;
        let mut ctx_ser = AgentRuntimeContext::new(
            &ws_ser,
            mock_endpoint("http://127.0.0.1:1".into()),
            false,
            false,
        )
        .await;
        let mut hooks_par = TurnHooks::default();
        let mut hooks_ser = TurnHooks::default();

        // Parallel batch: two allowed reads followed by a policy-denied read.
        let calls = vec![
            (
                "c1".into(),
                "read_file".into(),
                Ok(json!({"path": "a.txt"})),
            ),
            (
                "c2".into(),
                "read_file".into(),
                Ok(json!({"path": "b.txt"})),
            ),
            (
                "c3".into(),
                "read_file".into(),
                Ok(json!({"path": "blocked.txt"})),
            ),
        ];
        let (par_results, par_aborted) =
            execute_tool_batch(&mut ctx_par, &calls, true, &mut hooks_par).await;
        assert!(!par_aborted);

        // Serial equivalent via execute_one_tool_lifecycle.
        let budget = tools::tool_output_budget_for_context(Some(
            ctx_ser.endpoint.capabilities.context_window,
        ));
        let mut ser_results = Vec::new();
        for (id, name, arg_res) in &calls {
            let args = arg_res.as_ref().unwrap();
            let out = execute_one_tool_lifecycle(
                &mut ctx_ser,
                id,
                name,
                args,
                true,
                &mut hooks_ser,
                Some(budget),
            )
            .await;
            ser_results.push(out.into_batch_pair());
        }

        assert_eq!(par_results, ser_results);
        assert!(par_results[0].0 && par_results[0].1.contains("alpha"));
        assert!(par_results[1].0 && par_results[1].1.contains("beta"));
        assert!(!par_results[2].0 && par_results[2].1.contains("blocked by policy"));

        let par_audit = crate::audit_log::tail_events(&ws_par, 10);
        let ser_audit = crate::audit_log::tail_events(&ws_ser, 10);
        assert_eq!(par_audit.len(), 3);
        assert_eq!(ser_audit.len(), 3);
        assert_eq!(crate::audit_log::verify_hash_chain(&ws_par), Ok(3));
        assert_eq!(crate::audit_log::verify_hash_chain(&ws_ser), Ok(3));
        // Both workspaces record 2 ALLOW/ok + 1 DENY/denied.
        assert_eq!(
            par_audit
                .iter()
                .filter(|e| e.policy == "ALLOW" && e.outcome == "ok")
                .count(),
            2
        );
        assert_eq!(
            ser_audit
                .iter()
                .filter(|e| e.policy == "ALLOW" && e.outcome == "ok")
                .count(),
            2
        );
        assert_eq!(
            par_audit
                .iter()
                .filter(|e| e.policy == "DENY" && e.outcome == "denied")
                .count(),
            1
        );
        assert_eq!(
            ser_audit
                .iter()
                .filter(|e| e.policy == "DENY" && e.outcome == "denied")
                .count(),
            1
        );
        assert!(ctx_par.pending_approvals.is_empty());
        assert!(ctx_ser.pending_approvals.is_empty());

        ctx_par.shutdown().await;
        ctx_ser.shutdown().await;
        let _ = std::fs::remove_dir_all(&ws_par);
        let _ = std::fs::remove_dir_all(&ws_ser);
    }

    #[tokio::test]
    async fn batch_denial_and_cancellation_audit_all_calls_and_leak_no_pending_approvals() {
        let ws = std::env::temp_dir().join(format!(
            "champ-batch-cancel-{}-{}",
            std::process::id(),
            crate::security::random_hex(4)
        ));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("a.txt"), "hello\n").unwrap();

        let mut ctx = AgentRuntimeContext::new(
            &ws,
            mock_endpoint("http://127.0.0.1:1".into()),
            false,
            false,
        )
        .await;

        let cancel = crate::cancel::CancelHandle::new();
        let cancel_on_second = cancel.clone();
        let mut call_num = 0usize;
        let mut hooks = TurnHooks {
            approve: Some(Box::new(move |_req| {
                call_num += 1;
                if call_num == 1 {
                    // First call: explicitly denied.
                    false
                } else {
                    // Second call: user cancels while approval prompt is active.
                    cancel_on_second.cancel();
                    false
                }
            })),
            cancel: Some(cancel),
            ..Default::default()
        };

        let calls = vec![
            (
                "w1".into(),
                "write_file".into(),
                Ok(json!({"path": "one.txt", "content": "1"})),
            ),
            (
                "w2".into(),
                "write_file".into(),
                Ok(json!({"path": "two.txt", "content": "2"})),
            ),
            (
                "w3".into(),
                "read_file".into(),
                Ok(json!({"path": "a.txt"})),
            ),
        ];

        let (results, aborted) = execute_tool_batch(&mut ctx, &calls, false, &mut hooks).await;
        assert!(aborted);
        assert_eq!(results.len(), 3);
        assert!(!results[0].0 && results[0].1.contains("approval required"));
        assert!(!results[1].0 && results[1].1 == "error: cancelled");
        assert!(!results[2].0 && results[2].1 == "error: cancelled");
        assert!(
            ctx.pending_approvals.is_empty(),
            "no pending approvals may leak after denial + cancellation"
        );

        let events = crate::audit_log::tail_events(&ws, 10);
        assert_eq!(events.len(), 3);
        assert_eq!(events[0].outcome, "denied");
        assert_eq!(events[1].outcome, "cancelled");
        assert_eq!(events[2].outcome, "cancelled");
        assert_eq!(crate::audit_log::verify_hash_chain(&ws), Ok(3));

        ctx.shutdown().await;
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn workspace_mutation_heuristic_does_not_treat_probes_as_mutations() {
        assert!(!is_workspace_mutating_shell_args(
            &json!({"command": "docker info"})
        ));
        assert!(!is_workspace_mutating_shell_args(
            &json!({"command": "docker info 2>&1 | head -n 20"})
        ));
        assert!(!is_workspace_mutating_shell_args(
            &json!({"command": "trivy image quay.io/hellodk/base-image:tag"})
        ));
        assert!(!is_workspace_mutating_shell_args(
            &json!({"command": "curl -sI https://quay.io/v2/"})
        ));
        assert!(!is_workspace_mutating_shell_args(
            &json!({"command": "ls /var/run/docker.sock >/dev/null 2>&1"})
        ));
        assert!(!is_workspace_mutating_shell_args(
            &json!({"command": "unknown-probe --check"})
        ));
        assert!(is_workspace_mutating_shell_args(
            &json!({"command": "mkdir -p dist"})
        ));
        assert!(is_workspace_mutating_shell_args(
            &json!({"command": "echo hi > out.txt"})
        ));
        assert!(is_workspace_mutating_shell_args(
            &json!({"command": "git apply fix.patch"})
        ));
        assert!(is_workspace_mutating_shell_args(
            &json!({"command": "sed -i 's/a/b/' Dockerfile"})
        ));
    }

    #[test]
    fn extract_turn_tool_trace_keeps_calls_scrubs_secrets_and_truncates() {
        let msgs = vec![
            json!({"role": "user", "content": "scan repo"}),
            json!({"role": "assistant", "content": "", "tool_calls": [{"id": "c1", "function": {"name": "read_file"}}]}),
            json!({"role": "tool", "tool_call_id": "c1", "content": format!("api_key=sk-1234567890abcdef1234567890 {}", "x".repeat(5_000))}),
            json!({"role": "assistant", "content": "final answer"}),
        ];
        let trace = extract_turn_tool_trace(&msgs);
        assert_eq!(trace.len(), 2);
        assert_eq!(trace[0]["role"], "assistant");
        assert!(trace[0]["tool_calls"].is_array());
        let tool_content = trace[1]["content"].as_str().unwrap();
        assert!(!tool_content.contains("sk-1234567890abcdef1234567890"));
        assert!(tool_content.contains("[truncated in session log]"));
    }

    #[tokio::test]
    async fn read_only_explore_nudge_after_soft_cap() {
        let ws = std::env::temp_dir().join(format!("champ-ro-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();

        let mut ctx =
            AgentRuntimeContext::new(&ws, mock_endpoint("http://127.0.0.1:1".into()), true, true)
                .await;
        for i in 0..READ_ONLY_EXPLORE_FILE_SOFT_CAP {
            ctx.files_read.insert(format!("f{i}.rs"), None);
        }
        assert!(read_only_explore_cap_nudge(&ctx, "grep_search").is_none());
        assert!(read_only_explore_cap_nudge(&ctx, "read_file").is_some());
        ctx.shutdown().await;
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn record_file_read_tracks_batch_read_files_paths() {
        let ws = std::env::temp_dir().join(format!("champ-batch-track-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("a.rs"), "pub fn a() {}\n").unwrap();
        std::fs::write(ws.join("b.rs"), "pub fn b() {}\n").unwrap();

        let mut ctx =
            AgentRuntimeContext::new(&ws, mock_endpoint("http://127.0.0.1:1".into()), false, true)
                .await;
        record_file_read(&mut ctx, &json!({"paths": ["a.rs", "b.rs"]}));
        assert!(ctx.files_read.contains_key("a.rs"));
        assert!(ctx.files_read.contains_key("b.rs"));
        assert!(
            enforce_read_before_edit_guard(&ctx, "edit_file", &json!({"path": "a.rs"})).is_ok()
        );
        ctx.shutdown().await;
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn switch_model_repairs_dangling_tool_calls_and_resets_calibration() {
        let ws = std::env::temp_dir().join(format!("champ-switch-repair-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();

        let mut ctx =
            AgentRuntimeContext::new(&ws, mock_endpoint("http://127.0.0.1:1".into()), false, true)
                .await;
        ctx.token_calibration.chars_per_token = 1.25;
        ctx.messages
            .push(json!({"role": "user", "content": "read file"}));
        ctx.messages.push(json!({
            "role": "assistant",
            "content": Value::Null,
            "tool_calls": [{
                "id": "call_interrupted_1",
                "type": "function",
                "function": { "name": "read_file", "arguments": "{\"path\":\"Cargo.toml\"}" }
            }]
        }));

        let next = ctx.switch_model("gemma-12b").unwrap();
        assert_eq!(next.model, "gemma-12b");
        assert!(
            (ctx.token_calibration.chars_per_token
                - compaction::TokenCalibration::default().chars_per_token)
                .abs()
                < f64::EPSILON,
            "token calibration should reset on model switch"
        );
        assert!(
            ctx.messages.iter().any(|m| {
                m.get("role").and_then(|v| v.as_str()) == Some("tool")
                    && m.get("tool_call_id").and_then(|v| v.as_str()) == Some("call_interrupted_1")
            }),
            "dangling tool_call must receive synthesized tool response on model switch"
        );

        ctx.shutdown().await;
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn expand_at_mentions_reads_ranged_file_and_enforces_policy_deny() {
        let ws = std::env::temp_dir().join(format!("champ-at-mentions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::create_dir_all(ws.join(".champ")).unwrap();
        std::fs::write(ws.join("src/demo.rs"), "line1\nline2\nline3\nline4\n").unwrap();
        std::fs::write(ws.join("secret.env"), "TOKEN=topsecret\n").unwrap();
        std::fs::write(
            ws.join(".champ/policy.json"),
            r#"{"rules":[{"kind":"path","target":"*.env","decision":"DENY"}]}"#,
        )
        .unwrap();

        let mut ctx =
            AgentRuntimeContext::new(&ws, mock_endpoint("http://127.0.0.1:1".into()), false, true)
                .await;
        let expanded = expand_at_mentions(
            &mut ctx,
            "Inspect @src/demo.rs:2-3 and @secret.env and ignore user@example.com",
        )
        .await;
        assert!(expanded.contains("<context mention=\"@src/demo.rs:2-3\">"));
        assert!(expanded.contains("2: line2"));
        assert!(expanded.contains("3: line3"));
        assert!(!expanded.contains("1: line1"));
        assert!(expanded.contains("Blocked by workspace policy"));
        assert!(!expanded.contains("topsecret"));
        assert!(ctx.files_read.contains_key("src/demo.rs"));

        ctx.shutdown().await;
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn scoped_glob_and_subdirectory_rules_load_lazily_for_matching_paths() {
        let ws = std::env::temp_dir().join(format!("champ-scoped-rules-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(ws.join(".champ/rules")).unwrap();
        std::fs::create_dir_all(ws.join("packages/api/src")).unwrap();
        std::fs::write(
            ws.join(".champ/rules/rust-only.md"),
            "---\nglobs: [\"**/*.rs\"]\n---\nAlways return Result instead of panicking.\n",
        )
        .unwrap();
        std::fs::write(
            ws.join("packages/api/AGENTS.md"),
            "All API handlers must validate payloads.\n",
        )
        .unwrap();

        // Glob-scoped rule is NOT eagerly dumped into global system prompt.
        let sys = build_system_prompt(&ws, Some("BASE"));
        assert!(!sys.contains("Always return Result"));

        // Matching path triggers both glob rule and nested subdirectory AGENTS.md.
        let matched = load_scoped_rules_for_path(&ws, "packages/api/src/handler.rs");
        assert_eq!(matched.len(), 2);
        assert!(matched
            .iter()
            .any(|(_, b)| b.contains("Always return Result")));
        assert!(matched.iter().any(|(_, b)| b.contains("All API handlers")));

        // Non-matching path skips rust-only rule.
        let ts_matched = load_scoped_rules_for_path(&ws, "README.md");
        assert!(ts_matched.is_empty());

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn enforce_read_before_edit_guard_blocks_unread_and_stale_existing_files() {
        let ws = std::env::temp_dir().join(format!("champ-edit-guard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("existing.txt"), "v1\n").unwrap();

        let mut ctx =
            AgentRuntimeContext::new(&ws, mock_endpoint("http://127.0.0.1:1".into()), false, true)
                .await;
        // Brand-new file allowed with write_file
        assert!(enforce_read_before_edit_guard(
            &ctx,
            "write_file",
            &json!({"path": "brand_new.txt", "content": "hi"})
        )
        .is_ok());

        // Existing unread file rejected for edit_file & overwrite write_file
        assert!(enforce_read_before_edit_guard(
            &ctx,
            "edit_file",
            &json!({"path": "./existing.txt", "old_string": "v1", "new_string": "v2"})
        )
        .is_err());

        // After reading via canonicalized key, edit is allowed regardless of "./" prefix
        record_file_read(&mut ctx, &json!({"path": "existing.txt"}));
        assert!(enforce_read_before_edit_guard(
            &ctx,
            "edit_file",
            &json!({"path": "./existing.txt", "old_string": "v1", "new_string": "v2"})
        )
        .is_ok());

        ctx.shutdown().await;
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn budget_tracker_enforces_tool_call_limit_and_mid_turn_steering_injects_message() {
        let ws = std::env::temp_dir().join(format!("champ-budget-steer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("a.txt"), "hello\n").unwrap();

        // 1. Mid-turn steering injects queued user message after tool batch.
        let (url_s, srv_s) = spawn_mock_openai_sse_server(vec![
            sse_tool_calls_reply(&[("r1", "read_file", r#"{"path":"a.txt"}"#)]),
            sse_text_reply("steered done"),
        ])
        .await;
        let mut ctx_s = AgentRuntimeContext::new(&ws, mock_endpoint(url_s), false, true).await;
        let steer_once = Arc::new(std::sync::Mutex::new(Some(vec![
            "Focus only on error handling".to_string(),
        ])));
        let steer_clone = Arc::clone(&steer_once);
        let mut hooks_s = TurnHooks {
            take_steering_messages: Some(Box::new(move || {
                steer_clone
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                    .unwrap_or_default()
            })),
            ..TurnHooks::default()
        };
        let (reply_s, status_s) = run_loop_with_ctx(
            &mut ctx_s,
            "inspect a.txt",
            None,
            4,
            true,
            &mut hooks_s,
            &mut None,
            Some(false),
        )
        .await
        .expect("steered turn should succeed");
        assert_eq!(status_s, "success");
        assert_eq!(reply_s, "steered done");
        assert!(
            ctx_s.messages.iter().any(|m| {
                m.get("role").and_then(|v| v.as_str()) == Some("user")
                    && m.get("content")
                        .and_then(|v| v.as_str())
                        .is_some_and(|c| c.contains("Focus only on error handling"))
            }),
            "expected mid-turn steering message in conversation history"
        );
        ctx_s.shutdown().await;
        let _ = srv_s.await;

        // 2. BudgetTracker enforces max_tool_calls and returns budget_exhausted.
        let (url_b, srv_b) = spawn_mock_openai_sse_server(vec![sse_tool_calls_reply(&[(
            "r2",
            "read_file",
            r#"{"path":"a.txt"}"#,
        )])])
        .await;
        let mut ctx_b = AgentRuntimeContext::new(&ws, mock_endpoint(url_b), false, true).await;
        ctx_b.run_budget = Some(budget::RunBudget {
            max_tool_calls: Some(1),
            ..budget::RunBudget::default()
        });
        let mut hooks_b = TurnHooks::default();
        let (_reply_b, status_b) = run_loop_with_ctx(
            &mut ctx_b,
            "read a.txt",
            None,
            4,
            true,
            &mut hooks_b,
            &mut None,
            Some(false),
        )
        .await
        .expect("budget stop should return partial result cleanly");
        assert_eq!(status_b, "budget_exhausted");
        ctx_b.shutdown().await;
        let _ = srv_b.await;
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn porcelain_z_parser_handles_spaces_renames_and_untracked() {
        let raw = b" M file with spaces.rs\0R  new name.rs\0old name.rs\0?? brand_new.txt\0A  staged.rs\0";
        let snap = parse_porcelain_z_status(raw);
        assert!(snap.dirty.contains("file with spaces.rs"));
        assert!(snap.dirty.contains("new name.rs"));
        assert!(snap.dirty.contains("old name.rs"));
        assert!(snap.dirty.contains("brand_new.txt"));
        assert!(snap.dirty.contains("staged.rs"));
        assert!(snap.untracked.contains("brand_new.txt"));
        assert!(!snap.untracked.contains("staged.rs"));
    }

    #[test]
    fn conventional_commit_message_infers_type_scope_and_length_bound() {
        let msg1 = generate_conventional_commit_message(
            "",
            &["cli-rs/src/tls.rs".into()],
            "Fix proxy credential redaction.",
        );
        assert_eq!(msg1, "fix(tls): fix proxy credential redaction");
        assert!(msg1.len() <= 72);

        let msg2 = generate_conventional_commit_message(
            "",
            &["docs/GUIDE.md".into()],
            "Document enterprise CA bundle setup",
        );
        assert!(msg2.starts_with("docs"));
        assert!(msg2.len() <= 72);

        let long_task = "add ".to_string() + &"very-long-description-".repeat(8);
        let msg3 = generate_conventional_commit_message("", &["src/app.rs".into()], &long_task);
        assert!(msg3.len() <= 72, "msg too long: {msg3}");
    }

    #[tokio::test]
    async fn safe_commit_isolates_pre_staged_and_dirty_files_and_commits_clean_untracked() {
        let ws = std::env::temp_dir().join(format!(
            "champ-safe-commit-{}-{}",
            std::process::id(),
            crate::security::try_random_hex(4).unwrap()
        ));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();

        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(&ws)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .expect("git");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).into_owned()
        };

        git(&["init", "-q"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        std::fs::write(ws.join("keep.txt"), "base\n").unwrap();
        std::fs::write(ws.join("user_staged.txt"), "base\n").unwrap();
        git(&["add", "keep.txt", "user_staged.txt"]);
        git(&["commit", "-q", "-m", "chore: init"]);

        // User already staged a change in user_staged.txt and dirtied keep.txt before the turn.
        std::fs::write(ws.join("user_staged.txt"), "user staged edit\n").unwrap();
        git(&["add", "user_staged.txt"]);
        std::fs::write(ws.join("keep.txt"), "user unstaged edit\n").unwrap();

        let pre_dirty = snapshot_git_status_paths(&ws).await.unwrap().dirty;
        assert!(pre_dirty.contains("user_staged.txt"));
        assert!(pre_dirty.contains("keep.txt"));

        // 1. Overlapping dirty path MUST be refused without allow_dirty.
        let refused = commit_agent_changes_with_options(
            &ws,
            &["keep.txt".into()],
            "fix keep",
            &pre_dirty,
            false,
            None,
        )
        .await;
        assert!(refused.is_err());

        // 2. Clean newly created agent file commits ONLY itself, leaving user_staged.txt staged!
        std::fs::write(ws.join("agent_new.rs"), "pub fn hi() {}\n").unwrap();
        let (sha, subject) = commit_agent_changes_with_options(
            &ws,
            &["agent_new.rs".into()],
            "Add greeting helper",
            &pre_dirty,
            false,
            None,
        )
        .await
        .expect("clean new agent file should commit");
        assert!(!sha.is_empty());
        assert!(subject.starts_with("feat(") || subject.starts_with("feat:"));

        // Verify HEAD commit contains ONLY agent_new.rs (NOT user_staged.txt or keep.txt!).
        let committed_files = git(&["show", "--name-only", "--pretty=format:", "HEAD"]);
        assert_eq!(committed_files.trim(), "agent_new.rs");

        // Verify user_staged.txt is STILL staged in the index!
        let cached = git(&["diff", "--cached", "--name-only"]);
        assert_eq!(cached.trim(), "user_staged.txt");

        let _ = std::fs::remove_dir_all(&ws);
    }
}
