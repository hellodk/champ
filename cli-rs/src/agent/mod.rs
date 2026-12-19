pub mod compaction;
mod integrations;
pub mod jobs;
pub mod jsonl;
pub mod llm;
pub mod providers;
mod sandbox;
pub mod subagents;
pub mod tool_preview;
pub mod tools;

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

pub const DEFAULT_SYSTEM_PROMPT: &str = "You are Champ, a security-conscious coding agent. Use tools to read the repo, search docs/architecture (prefer search_docs, architecture_overview, and codebase_search before guessing), query LSP diagnostics/navigation and MCP tools when configured, and make clean verified changes. Do not exfiltrate secrets.";
const MAX_PARALLEL_READ_TOOLS: usize = 4;
const DOOM_LOOP_FAILURE_THRESHOLD: usize = 3;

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

pub fn build_system_prompt(workspace: &Path, base: Option<&str>) -> String {
    let mut parts = vec![base.unwrap_or(DEFAULT_SYSTEM_PROMPT).to_string()];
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
                    let take = budget.min(trimmed.chars().count());
                    let slice: String = trimmed.chars().take(take).collect();
                    budget = budget.saturating_sub(take);
                    let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("rule.md");
                    parts.push(format!("Rule ({name}):\n{slice}"));
                }
            }
        }
    }
    parts.join("\n\n")
}

pub struct ThinkingTagRouter {
    in_think: bool,
    pending: String,
}

impl Default for ThinkingTagRouter {
    fn default() -> Self {
        Self {
            in_think: false,
            pending: String::new(),
        }
    }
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
                let flush_len = floor_char_boundary(&self.pending, self.pending.len().saturating_sub(keep));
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
                let flush_len = floor_char_boundary(&self.pending, self.pending.len().saturating_sub(keep));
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

pub struct TurnHooks {
    pub on_text: Option<Box<dyn FnMut(&str) + Send>>,
    pub on_reasoning: Option<Box<dyn FnMut(&str) + Send>>,
    pub on_tool_start: Option<Box<dyn FnMut(&str, &str, &Value) + Send>>,
    pub on_tool_result: Option<Box<dyn FnMut(&str, &str, bool, &str) + Send>>,
    pub on_plan: Option<Box<dyn FnMut(&[tools::TodoItem]) + Send>>,
    pub on_ask_user: Option<Box<dyn FnMut(&str, &[String]) -> Option<String> + Send>>,
    pub approve: Option<Box<dyn FnMut(&tool_preview::ApprovalRequest) -> bool + Send>>,
    pub abort: Option<Arc<AtomicBool>>,
}

impl Default for TurnHooks {
    fn default() -> Self {
        Self {
            on_text: None,
            on_reasoning: None,
            on_tool_start: None,
            on_tool_result: None,
            on_plan: None,
            on_ask_user: None,
            approve: None,
            abort: None,
        }
    }
}

pub struct AgentRuntimeContext {
    pub workspace: PathBuf,
    pub endpoint: llm::LlmEndpoint,
    pub mcp: McpManager,
    pub lsp: LspManager,
    pub read_only: bool,
    pub auto_approve: bool,
    pub subagent_depth: u8,
    pub system_prompt: String,
    pub allowed_tools: Option<Vec<String>>,
    pub allowed_write_paths: Option<Vec<String>>,
    pub pending_edits: Vec<crate::review_cmd::PendingEdit>,
    pub session_policy_rules: Vec<crate::policy_cmd::PolicyRule>,
    pub files_read: HashMap<String, Option<SystemTime>>,
    pub proactive_compact_ratio: f64,
    pub plan_items: Vec<tools::TodoItem>,
    pub last_file_checkpoint_id: Option<String>,
    pub messages: Vec<Value>,
    pub session_id: Option<String>,
    pub last_usage: Option<llm::TokenUsage>,
    pub cumulative_usage: llm::TokenUsage,
    pub token_calibration: compaction::TokenCalibration,
}

impl AgentRuntimeContext {
    pub async fn new(
        workspace: &Path,
        endpoint: llm::LlmEndpoint,
        read_only: bool,
        auto_approve: bool,
    ) -> Self {
        let mcp = McpManager::connect_workspace_async(workspace).await;
        let lsp = LspManager::new(workspace);
        let sys_prompt = build_system_prompt(workspace, None);
        let messages = vec![json!({
            "role": "system",
            "content": sys_prompt
        })];
        Self {
            workspace: workspace.to_path_buf(),
            endpoint,
            mcp,
            lsp,
            read_only,
            auto_approve,
            subagent_depth: 0,
            system_prompt: sys_prompt,
            allowed_tools: None,
            allowed_write_paths: None,
            pending_edits: Vec::new(),
            session_policy_rules: Vec::new(),
            files_read: HashMap::new(),
            proactive_compact_ratio: compaction::compaction_ratio(),
            plan_items: Vec::new(),
            last_file_checkpoint_id: None,
            messages,
            session_id: None,
            last_usage: None,
            cumulative_usage: llm::TokenUsage::default(),
            token_calibration: compaction::TokenCalibration::default(),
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

    pub fn rewind_last_turn(&mut self, cp_id: Option<&str>) -> Result<Vec<String>, String> {
        let sid = self
            .session_id
            .clone()
            .ok_or_else(|| "no active session id to rewind".to_string())?;
        let restored = crate::session_log::restore_file_checkpoint(&self.workspace, &sid, cp_id)?;
        // Roll back the most recent user+assistant+tool turn in memory cleanly.
        if let Some(last_user) = self
            .messages
            .iter()
            .rposition(|m| m.get("role").and_then(|v| v.as_str()) == Some("user"))
        {
            let non_sys = self.messages[..last_user]
                .iter()
                .filter(|m| m.get("role").and_then(|v| v.as_str()) != Some("system"))
                .count();
            self.messages.truncate(last_user);
            let _ = crate::session_log::truncate_session_to_turn_count(
                &self.workspace,
                &sid,
                non_sys,
            );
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
        if let Some(first) = self.messages.first_mut() {
            if first.get("role").and_then(|v| v.as_str()) == Some("system") {
                first["content"] = Value::String(prompt);
            }
        }
        self
    }

    pub fn load_session(&mut self, session_id: &str) -> Result<usize, String> {
        if !crate::session::is_valid_session_id(session_id) {
            return Err(format!("invalid session id: {session_id}"));
        }
        let replay = crate::session::load_session_replay(&self.workspace, session_id)?;
        let count = replay.messages.len();
        self.messages = vec![json!({
            "role": "system",
            "content": self.system_prompt
        })];
        if let Some(ctx) = replay.resume_system {
            self.messages.push(json!({ "role": "system", "content": ctx }));
        }
        self.messages.extend(replay.messages);
        self.session_id = Some(session_id.to_string());
        Ok(count)
    }

    pub fn switch_model(&mut self, target: &str) -> Result<llm::LlmEndpoint, String> {
        let next = llm::switch_endpoint_model(&self.endpoint, target)?;
        self.endpoint = next.clone();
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
        match profile {
            "read-only" => {
                self.read_only = true;
                self.auto_approve = false;
                Ok(())
            }
            "supervised" => {
                self.read_only = false;
                self.auto_approve = false;
                Ok(())
            }
            "autonomous" => {
                self.read_only = false;
                self.auto_approve = true;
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

    pub fn reset_conversation(&mut self) {
        self.messages = vec![json!({
            "role": "system",
            "content": self.system_prompt
        })];
    }

    pub fn tool_specs(&self) -> Vec<Value> {
        let mut specs = tools::tool_specs(self.read_only, Some(&self.mcp));
        specs.extend(LspManager::tool_specs());
        specs.extend(crate::plugins::custom_tool_specs(
            &self.workspace,
            self.read_only,
        ));
        if self.subagent_depth < subagents::MAX_SUBAGENT_DEPTH {
            specs.push(subagents::subagent_tool_spec());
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
        crate::agent::jobs::JobManager::global().kill_workspace(&self.workspace);
        self.mcp.shutdown().await;
        self.lsp.shutdown().await;
    }
}

pub fn resolve_flags_endpoint(flags: &Flags) -> Result<llm::LlmEndpoint, String> {
    llm::resolve_endpoint_with_overrides(
        flags.provider.as_deref(),
        flags.model.as_deref(),
        flags.base_url.as_deref(),
        flags.api_key.as_deref(),
    )
}

pub async fn run_from_flags(workspace: &Path, flags: &Flags, task: &str) -> i32 {
    let mut hooks = TurnHooks::default();
    let mut jsonl_sink = if flags.json {
        Some(jsonl::JsonlEventSink::new())
    } else {
        None
    };
    let headless = flags.json || flags.rpc || !stdin_is_tty();
    match run_turn(
        workspace,
        flags,
        task,
        headless,
        &mut hooks,
        &mut jsonl_sink,
        None,
        None,
    )
    .await
    {
        Ok((reply, _status)) => {
            let model = resolve_flags_endpoint(flags)
                .map(|e| e.model)
                .unwrap_or_else(|_| "unknown".into());
            let _ = crate::session_log::append_agent_turn(
                workspace,
                flags.session.as_deref(),
                &model,
                task,
                &reply,
            );
            0
        }
        Err(e) => {
            if let Some(sink) = jsonl_sink.as_mut() {
                let _ = sink.error(&e);
                let _ = sink.session_completed("failed");
            }
            eprintln!("champ: {e}");
            1
        }
    }
}

pub async fn run_turn(
    workspace: &Path,
    flags: &Flags,
    task: &str,
    headless: bool,
    hooks: &mut TurnHooks,
    jsonl: &mut Option<jsonl::JsonlEventSink>,
    endpoint: Option<&llm::LlmEndpoint>,
    _mcp: Option<&crate::mcp_client::McpHub>,
) -> Result<(String, &'static str), String> {
    let read_only = permission_read_only(flags);
    let auto_approve = flags.yes || flags.permission_profile.as_deref() == Some("autonomous");
    let max_iter = flags.max_iterations.unwrap_or(40);
    let ep = if let Some(e) = endpoint {
        e.clone()
    } else {
        resolve_flags_endpoint(flags)?
    };
    let mut ctx = AgentRuntimeContext::new(workspace, ep.clone(), read_only, auto_approve).await;
    if let Some(skill_name) = &flags.skill {
        if let Some(sk) = crate::skills::resolve_skill(workspace, skill_name, flags.no_skills) {
            if !sk.allowed_tools.is_empty() {
                ctx.allowed_tools = Some(sk.allowed_tools);
            }
            ctx.messages.push(json!({
                "role": "system",
                "content": format!("Active skill /{}:\n{}", sk.name, sk.body)
            }));
        }
    }
    if let Some(id) = flags.session.as_deref() {
        let count = ctx.load_session(id)?;
        if count > 0 && jsonl.is_none() {
            eprintln!("champ: resumed session {id} ({count} message(s) in context)");
        }
    }

    if let Some(sink) = jsonl.as_mut() {
        let _ = sink.start_session(
            &workspace.display().to_string(),
            flags.session.as_deref(),
            Some(&ep.model),
            flags
                .mode
                .as_ref()
                .map(|m| format!("{m:?}"))
                .unwrap_or_else(|| "oneshot".into())
                .as_str(),
        );
    }

    run_session_hooks(HookEvent::SessionStart, flags.session.as_deref(), workspace).await;
    let result = run_loop_with_ctx(
        &mut ctx,
        task,
        flags.session.as_deref(),
        max_iter,
        headless,
        hooks,
        jsonl,
        None,
    )
    .await;
    run_session_hooks(HookEvent::SessionEnd, flags.session.as_deref(), workspace).await;
    ctx.shutdown().await;

    if let Some(sink) = jsonl.as_mut() {
        match &result {
            Ok((_, status)) => {
                let final_status = if *status == "cancelled" {
                    "cancelled"
                } else {
                    "completed"
                };
                let _ = sink.session_completed(final_status);
            }
            Err(msg) => {
                let _ = sink.error(msg);
                let _ = sink.session_completed("failed");
            }
        }
    }
    result
}

pub fn permission_read_only(flags: &Flags) -> bool {
    if flags.permission_profile.as_deref() == Some("read-only") {
        return true;
    }
    std::env::var("CHAMP_PERMISSION_PROFILE").ok().as_deref() == Some("read-only")
}

fn stdin_is_tty() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
}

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
    let effective_task = match prompt_hook.additional_context {
        Some(extra) => format!("{task}\n\n[Hook context]\n{extra}"),
        None => task.to_string(),
    };
    ctx.messages
        .push(json!({ "role": "user", "content": effective_task }));
    let tools = ctx.tool_specs();
    let stream_to_stdout =
        print_stdout_deltas.unwrap_or_else(|| jsonl.is_none() && hooks.on_text.is_none());

    let mut last_failure_sig: Option<(String, String)> = None;
    let mut consecutive_failures = 0usize;
    let mut turn_file_cp_id: Option<String> = None;

    for _ in 0..max_iter {
        if hooks
            .abort
            .as_ref()
            .is_some_and(|f| f.load(Ordering::SeqCst))
        {
            return Ok(("".into(), "cancelled"));
        }

        let _compact_report = ctx.compact(false).await;
        let ep = ctx.endpoint.clone();
        crate::routing_state::record_coding_turn(
            &ep.id,
            ep.kind.as_str(),
            &ep.model,
            &ep.name,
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

        let mut resp =
            match llm::chat_stream(&ep, &ctx.messages, &tools, Some(&mut delta_cb), abort_ref)
                .await
            {
                Ok(r) => r,
                Err(e) if e == "aborted" => return Ok(("".into(), "cancelled")),
                Err(e) => {
                    if let Some(sink) = jsonl.as_mut() {
                        let _ = sink.error(&e);
                    }
                    if let Some(cb) = hooks.on_text.as_mut() {
                        cb("");
                    }
                    return Err(e);
                }
            };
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
        resp.content = strip_thinking_tags(&resp.content);

        if let Some(ref u) = resp.usage {
            ctx.token_calibration.observe(&ctx.messages, u.prompt_tokens);
            ctx.last_usage = Some(u.clone());
            ctx.cumulative_usage.prompt_tokens += u.prompt_tokens;
            ctx.cumulative_usage.completion_tokens += u.completion_tokens;
            ctx.cumulative_usage.total_tokens += u.total_tokens;
        }
        ctx.messages.push(resp.to_assistant_message());

        if resp.tool_calls.is_empty() {
            if let Some(sink) = jsonl.as_mut() {
                let _ = sink.message_completed(&resp.content, "completed");
            } else if stream_to_stdout && !resp.content.ends_with('\n') && !resp.content.is_empty()
            {
                println!();
            }
            if let (Some(sid), Some(cp_id)) = (ctx.session_id.as_deref(), turn_file_cp_id.as_deref()) {
                let _ = crate::session_log::record_post_checkpoint_hashes(&ctx.workspace, sid, cp_id);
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
            let _ = run_lifecycle_hooks(HookEvent::Stop, ctx.session_id.as_deref(), None, &ctx.workspace).await;
            return Ok((resp.content, "success"));
        }

        if stream_to_stdout && !resp.content.is_empty() && !resp.content.ends_with('\n') {
            println!();
        }

        let parsed_calls: Vec<(String, String, Result<Value, String>)> = resp
            .tool_calls
            .iter()
            .map(|c| {
                let raw = c.arguments.trim();
                let parsed = if raw.is_empty() {
                    Ok(json!({}))
                } else {
                    serde_json::from_str::<Value>(raw)
                        .map_err(|e| format!("invalid tool arguments JSON: {e}"))
                };
                (c.id.clone(), c.name.clone(), parsed)
            })
            .collect();

        if turn_file_cp_id.is_none() {
            if let Some(sid) = ctx.session_id.as_deref() {
                let mutpaths: Vec<String> = parsed_calls
                    .iter()
                    .filter(|(_, n, _)| is_mutating_file_tool(n))
                    .filter_map(|(_, _, r)| {
                        r.as_ref()
                            .ok()
                            .and_then(|v| v.get("path"))
                            .and_then(|p| p.as_str())
                            .map(str::to_string)
                    })
                    .collect();
                if !mutpaths.is_empty() {
                    if let Ok(cp_id) = crate::session_log::create_file_checkpoint(&ctx.workspace, sid, &mutpaths) {
                        let _ = crate::session_log::append_checkpoint_with_file_id(
                            &ctx.workspace,
                            sid,
                            "pre-mutation",
                            "Automatic pre-edit checkpoint",
                            Some(&cp_id),
                        );
                        ctx.last_file_checkpoint_id = Some(cp_id.clone());
                        turn_file_cp_id = Some(cp_id);
                    }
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

        let (results, was_aborted) = execute_tool_batch(ctx, &parsed_calls, headless, hooks).await;
        let out_budget =
            tools::tool_output_budget_for_context(Some(ctx.endpoint.capabilities.context_window));

        for ((id, name, arg_res), (ok, content)) in parsed_calls.iter().zip(results.into_iter()) {
            let budgeted = tools::budget_tool_output_with_spill(
                Some(&ctx.workspace),
                id,
                &content,
                out_budget,
            );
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
            if !ok {
                let sig = (
                    name.clone(),
                    arg_res
                        .as_ref()
                        .map(|v| v.to_string())
                        .unwrap_or_default(),
                );
                if last_failure_sig.as_ref() == Some(&sig) {
                    consecutive_failures += 1;
                } else {
                    last_failure_sig = Some(sig);
                    consecutive_failures = 1;
                }
            } else {
                last_failure_sig = None;
                consecutive_failures = 0;
            }
            ctx.messages.push(json!({
                "role": "tool",
                "tool_call_id": id,
                "content": budgeted
            }));
        }
        if consecutive_failures >= DOOM_LOOP_FAILURE_THRESHOLD {
            ctx.messages.push(json!({
                "role": "system",
                "content": "Doom-loop guard triggered: the exact same tool call failed 3 consecutive times. Stop repeating identical arguments, inspect the error, and try a different approach or explain the blocker."
            }));
            consecutive_failures = 0;
        }
        if was_aborted {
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
            eprintln!(
                "champ: recorded review {rev_id} — \"champ review list\" to inspect"
            );
        }
        ctx.pending_edits.clear();
    }
    let _ = run_lifecycle_hooks(HookEvent::Stop, ctx.session_id.as_deref(), None, &ctx.workspace).await;
    Err("max iterations reached".into())
}

fn is_mutating_file_tool(name: &str) -> bool {
    matches!(
        name,
        "write_file" | "create_file" | "edit_file" | "apply_hunks" | "delete_file"
    )
}

fn is_disk_observing_tool(name: &str) -> bool {
    matches!(name, "run_tests" | "run_terminal_cmd" | "git_status" | "git_diff" | "git_log")
        || LspManager::is_lsp_tool(name)
}

fn check_runtime_tool_allowed(ctx: &AgentRuntimeContext, name: &str) -> Result<(), String> {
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
        if ctx.mcp.has_tool(name) {
            if ctx.mcp.is_read_only_tool(name) {
                return Ok(());
            }
            return Err(format!("MCP tool {name} disabled in read-only mode"));
        }
        if crate::plugins::find_custom_tool(&ctx.workspace, name).is_some() {
            return Err(format!("plugin tool {name} disabled in read-only mode"));
        }
        return Err(format!("tool {name} disabled in read-only mode"));
    }
    Ok(())
}

fn can_run_in_parallel(ctx: &AgentRuntimeContext, name: &str, args: &Value) -> bool {
    if check_runtime_tool_allowed(ctx, name).is_err() {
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

async fn execute_tool_batch(
    ctx: &mut AgentRuntimeContext,
    calls: &[(String, String, Result<Value, String>)],
    headless: bool,
    hooks: &mut TurnHooks,
) -> (Vec<(bool, String)>, bool) {
    let mut out: Vec<Option<(bool, String)>> = vec![None; calls.len()];
    let mut aborted = false;
    let mut i = 0usize;

    // Execute contiguous parallel-safe runs in bounded chunks while preserving causal
    // ordering across any sequential/mutating calls.
    while i < calls.len() {
        if hooks
            .abort
            .as_ref()
            .is_some_and(|f| f.load(Ordering::SeqCst))
        {
            aborted = true;
            break;
        }
        let (_, name, arg_res) = &calls[i];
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
                if hooks
                    .abort
                    .as_ref()
                    .is_some_and(|f| f.load(Ordering::SeqCst))
                {
                    aborted = true;
                    break;
                }
                let ws = ctx.workspace.clone();
                let auto_approve = ctx.auto_approve;
                let session_rules = ctx.session_policy_rules.clone();
                let futs = chunk.iter().filter_map(|&idx| {
                    let (_, name_ref, arg_ref) = &calls[idx];
                    let args_c = arg_ref.as_ref().ok()?.clone();
                    let ws_c = ws.clone();
                    let name_c = name_ref.clone();
                    let rules_c = session_rules.clone();
                    Some(async move {
                        let mut dummy_pending = Vec::new();
                        let res = tools::execute_with_session_rules(
                            &ws_c,
                            &name_c,
                            &args_c,
                            auto_approve,
                            true,
                            &rules_c,
                            None,
                            &mut dummy_pending,
                            None,
                        )
                        .await;
                        let pair = match res {
                            Ok(s) => (true, s),
                            Err(e) => (false, format!("error: {e}")),
                        };
                        (idx, name_c, args_c, pair)
                    })
                });
                for (idx, name_c, args_c, pair) in futures_util::future::join_all(futs).await {
                    if pair.0 && name_c == "read_file" {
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

        if is_disk_observing_tool(name) {
            if let (Some(sid), Some(cp_id)) = (
                ctx.session_id.as_deref(),
                ctx.last_file_checkpoint_id.as_deref(),
            ) {
                let _ = crate::session_log::record_post_checkpoint_hashes(&ctx.workspace, sid, cp_id);
            }
        }
        let res = execute_one_tool(ctx, name, args, headless, hooks).await;
        let pair = match res {
            Ok(s) => (true, s),
            Err(e) => (false, format!("error: {e}")),
        };
        out[i] = Some(pair);
        i += 1;
    }

    let finalized = out
        .into_iter()
        .map(|item| {
            item.unwrap_or_else(|| {
                (
                    false,
                    if aborted {
                        "error: cancelled".into()
                    } else {
                        "error: missing tool result".into()
                    },
                )
            })
        })
        .collect();
    (finalized, aborted)
}

fn file_mtime_for_rel(workspace: &Path, rel: &str) -> Option<SystemTime> {
    tools::resolve_in_workspace(workspace, rel)
        .ok()
        .and_then(|p| std::fs::metadata(p).ok())
        .and_then(|m| m.modified().ok())
}

fn record_file_read(ctx: &mut AgentRuntimeContext, args: &Value) {
    if let Some(rel) = args.get("path").and_then(|v| v.as_str()) {
        let mtime = file_mtime_for_rel(&ctx.workspace, rel);
        ctx.files_read.insert(rel.to_string(), mtime);
    }
}

fn read_before_edit_warning(ctx: &AgentRuntimeContext, rel: &str) -> Option<String> {
    match ctx.files_read.get(rel) {
        None => Some(format!(
            "[warning: edited \"{rel}\" without calling read_file first in this session]\n"
        )),
        Some(prev_mtime) => {
            let now_mtime = file_mtime_for_rel(&ctx.workspace, rel);
            if prev_mtime.is_some() && now_mtime.is_some() && *prev_mtime != now_mtime {
                Some(format!(
                    "[warning: \"{rel}\" changed on disk since last read_file]\n"
                ))
            } else {
                None
            }
        }
    }
}

async fn execute_one_tool(
    ctx: &mut AgentRuntimeContext,
    name: &str,
    args: &Value,
    headless: bool,
    hooks: &mut TurnHooks,
) -> Result<String, String> {
    check_runtime_tool_allowed(ctx, name)?;

    if LspManager::is_lsp_tool(name) {
        let approve_cb = hooks
            .approve
            .as_mut()
            .map(|b| b.as_mut() as &mut (dyn FnMut(&tool_preview::ApprovalRequest) -> bool + Send));
        let (policy_label, effective_args, pre_ctx) = tools::preflight_hooks_and_policy(
            &ctx.workspace,
            &ctx.session_policy_rules,
            name,
            args,
            headless,
            ctx.auto_approve,
            crate::policy_cmd::tool_requires_approval(name),
            approve_cb,
        )
        .await?;
        let res = ctx.lsp.execute_tool(name, &effective_args).await;
        return tools::finish_hooked_tool(
            &ctx.workspace,
            name,
            &effective_args,
            &policy_label,
            pre_ctx,
            res,
        )
        .await;
    }

    if name == "delegate_task" {
        let approve_cb = hooks
            .approve
            .as_mut()
            .map(|b| b.as_mut() as &mut (dyn FnMut(&tool_preview::ApprovalRequest) -> bool + Send));
        let (policy_label, effective_args, pre_ctx) = tools::preflight_hooks_and_policy(
            &ctx.workspace,
            &ctx.session_policy_rules,
            name,
            args,
            headless,
            ctx.auto_approve,
            crate::policy_cmd::tool_requires_approval(name),
            approve_cb,
        )
        .await?;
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
        let ro = ctx.read_only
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
        let res = subagents::run_subagent(
            &ctx.workspace,
            &ctx.endpoint,
            subagents::SubagentRequest {
                role,
                task,
                read_only: ro,
                max_iterations,
                model,
                depth: ctx.subagent_depth,
                session_policy_rules: ctx.session_policy_rules.clone(),
                allowed_tools: ctx.allowed_tools.clone(),
                allowed_write_paths: ctx.allowed_write_paths.clone(),
            },
            ctx.read_only,
            ctx.auto_approve,
            hooks.abort.clone(),
        )
        .await
        .map(|outcome| {
            format!(
                "[Subagent {} | model={}]\n{}",
                outcome.role, outcome.model, outcome.output
            )
        });
        return tools::finish_hooked_tool(
            &ctx.workspace,
            name,
            &effective_args,
            &policy_label,
            pre_ctx,
            res,
        )
        .await;
    }

    if name == "todo_write" {
        let (policy_label, effective_args, pre_ctx) = tools::preflight_hooks_and_policy(
            &ctx.workspace,
            &ctx.session_policy_rules,
            name,
            args,
            headless,
            ctx.auto_approve,
            crate::policy_cmd::tool_requires_approval(name),
            None,
        )
        .await?;
        let res = tools::execute_inner(
            &ctx.workspace,
            name,
            &effective_args,
            ctx.auto_approve,
            &mut ctx.pending_edits,
            Some(&ctx.mcp),
        )
        .await;
        let out = tools::finish_hooked_tool(
            &ctx.workspace,
            name,
            &effective_args,
            &policy_label,
            pre_ctx,
            res,
        )
        .await?;
        if let Ok(items) = tools::parse_todo_items(&effective_args) {
            ctx.plan_items = items.clone();
            if let Some(cb) = hooks.on_plan.as_mut() {
                cb(&items);
            }
        }
        return Ok(out);
    }

    if name == "ask_user" {
        if !headless {
            if let Some(cb) = hooks.on_ask_user.as_mut() {
                let (policy_label, effective_args, pre_ctx) = tools::preflight_hooks_and_policy(
                    &ctx.workspace,
                    &ctx.session_policy_rules,
                    name,
                    args,
                    headless,
                    ctx.auto_approve,
                    crate::policy_cmd::tool_requires_approval(name),
                    None,
                )
                .await?;
                let q = effective_args
                    .get("question")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let opts: Vec<String> = effective_args
                    .get("options")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                let res = match cb(q, &opts) {
                    Some(answer) => Ok(format!("User answer: {answer}\n")),
                    None => Ok(format!(
                        "[ask_user: dismissed] User dismissed prompt \"{q}\". Proceed carefully using repository conventions and state assumptions clearly.\n"
                    )),
                };
                return tools::finish_hooked_tool(
                    &ctx.workspace,
                    name,
                    &effective_args,
                    &policy_label,
                    pre_ctx,
                    res,
                )
                .await;
            }
        }
        return tools::execute_with_session_rules_and_writes(
            &ctx.workspace,
            name,
            args,
            ctx.auto_approve,
            headless,
            &ctx.session_policy_rules,
            None,
            &mut ctx.pending_edits,
            Some(&ctx.mcp),
            ctx.allowed_write_paths.as_deref(),
        )
        .await;
    }

    if tools::is_builtin_tool(name) {
        let warning = if matches!(name, "edit_file" | "apply_hunks") {
            args.get("path")
                .and_then(|v| v.as_str())
                .and_then(|rel| read_before_edit_warning(ctx, rel))
        } else {
            None
        };
        let approve_cb = hooks
            .approve
            .as_mut()
            .map(|b| b.as_mut() as &mut (dyn FnMut(&tool_preview::ApprovalRequest) -> bool + Send));
        let mut res = tools::execute_with_session_rules_and_writes(
            &ctx.workspace,
            name,
            args,
            ctx.auto_approve,
            headless,
            &ctx.session_policy_rules,
            approve_cb,
            &mut ctx.pending_edits,
            Some(&ctx.mcp),
            ctx.allowed_write_paths.as_deref(),
        )
        .await?;
        if matches!(
            name,
            "read_file" | "write_file" | "create_file" | "edit_file" | "apply_hunks"
        ) {
            record_file_read(ctx, args);
        }
        if let Some(w) = warning {
            res = format!("{w}{res}");
        }
        return Ok(res);
    }

    if ctx.mcp.has_tool(name) {
        let is_ro_mcp = ctx.mcp.is_read_only_tool(name);
        if ctx.read_only && !is_ro_mcp {
            return Err(format!("MCP tool {name} disabled in read-only mode"));
        }
        let approve_cb = hooks
            .approve
            .as_mut()
            .map(|b| b.as_mut() as &mut (dyn FnMut(&tool_preview::ApprovalRequest) -> bool + Send));
        let (policy_label, effective_args, pre_ctx) = tools::preflight_hooks_and_policy(
            &ctx.workspace,
            &ctx.session_policy_rules,
            name,
            args,
            headless,
            ctx.auto_approve,
            !is_ro_mcp,
            approve_cb,
        )
        .await?;
        let res = ctx.mcp.call_tool(name, &effective_args).await;
        return tools::finish_hooked_tool(
            &ctx.workspace,
            name,
            &effective_args,
            &policy_label,
            pre_ctx,
            res,
        )
        .await;
    }

    if let Some(plugin_tool) = crate::plugins::find_custom_tool(&ctx.workspace, name) {
        if ctx.read_only {
            return Err(format!("plugin tool {name} disabled in read-only mode"));
        }
        let approve_cb = hooks
            .approve
            .as_mut()
            .map(|b| b.as_mut() as &mut (dyn FnMut(&tool_preview::ApprovalRequest) -> bool + Send));
        let (policy_label, effective_args, pre_ctx) = tools::preflight_hooks_and_policy(
            &ctx.workspace,
            &ctx.session_policy_rules,
            name,
            args,
            headless,
            ctx.auto_approve,
            crate::policy_cmd::tool_requires_approval(name),
            approve_cb,
        )
        .await?;
        let res =
            crate::plugins::execute_custom_tool(&ctx.workspace, &plugin_tool, &effective_args).await;
        return tools::finish_hooked_tool(
            &ctx.workspace,
            name,
            &effective_args,
            &policy_label,
            pre_ctx,
            res,
        )
        .await;
    }

    let approve_cb = hooks
        .approve
        .as_mut()
        .map(|b| b.as_mut() as &mut (dyn FnMut(&tool_preview::ApprovalRequest) -> bool + Send));
    tools::execute_with_session_rules_and_writes(
        &ctx.workspace,
        name,
        args,
        ctx.auto_approve,
        headless,
        &ctx.session_policy_rules,
        approve_cb,
        &mut ctx.pending_edits,
        Some(&ctx.mcp),
        ctx.allowed_write_paths.as_deref(),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let _ = std::fs::remove_dir_all(&ws);
    }
}