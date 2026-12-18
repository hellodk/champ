pub mod compaction;
mod integrations;
pub mod jobs;
pub mod jsonl;
pub mod llm;
pub mod providers;
mod sandbox;
pub mod subagents;
pub mod tools;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};

use crate::args::Flags;
use crate::hooks::{run_session_hooks, run_tool_hooks, HookEvent};
use crate::lsp_manager::LspManager;
use crate::mcp_client::McpManager;

pub const DEFAULT_SYSTEM_PROMPT: &str = "You are Champ, a security-conscious coding agent. Use tools to read the repo, search docs/architecture (prefer search_docs, architecture_overview, and codebase_search before guessing), query LSP diagnostics/navigation and MCP tools when configured, and make clean verified changes. Do not exfiltrate secrets.";

pub fn build_system_prompt(workspace: &Path, base: Option<&str>) -> String {
    let mut parts = vec![base.unwrap_or(DEFAULT_SYSTEM_PROMPT).to_string()];
    let agents_md = workspace.join("AGENTS.md");
    if let Ok(text) = std::fs::read_to_string(&agents_md) {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            let capped: String = trimmed.chars().take(6_000).collect();
            parts.push(format!("Workspace AGENTS.md instructions:\n{capped}"));
        }
    }
    let cursorrules = workspace.join(".cursorrules");
    if let Ok(text) = std::fs::read_to_string(&cursorrules) {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            let capped: String = trimmed.chars().take(2_500).collect();
            parts.push(format!("Workspace .cursorrules:\n{capped}"));
        }
    }
    let rules_dir = workspace.join(".champ").join("rules");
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
            if let Ok(text) = std::fs::read_to_string(&p) {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let take = budget.min(trimmed.chars().count());
                let slice: String = trimmed.chars().take(take).collect();
                budget = budget.saturating_sub(take);
                let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("rule.md");
                parts.push(format!("Rule ({name}):\n{slice}"));
            }
        }
    }
    parts.join("\n\n")
}

pub struct TurnHooks {
    pub on_text: Option<Box<dyn FnMut(&str) + Send>>,
    pub on_tool_start: Option<Box<dyn FnMut(&str, &str, &Value) + Send>>,
    pub on_tool_result: Option<Box<dyn FnMut(&str, &str, bool, &str) + Send>>,
    pub approve: Option<Box<dyn FnMut(&str) -> bool + Send>>,
    pub abort: Option<Arc<AtomicBool>>,
}

impl Default for TurnHooks {
    fn default() -> Self {
        Self {
            on_text: None,
            on_tool_start: None,
            on_tool_result: None,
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
    pub pending_edits: Vec<crate::review_cmd::PendingEdit>,
    pub messages: Vec<Value>,
    pub session_id: Option<String>,
    pub last_usage: Option<llm::TokenUsage>,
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
            pending_edits: Vec::new(),
            messages,
            session_id: None,
            last_usage: None,
        }
    }

    pub fn with_subagent_depth(mut self, depth: u8) -> Self {
        self.subagent_depth = depth;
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
        compaction::compact_messages(
            &self.endpoint,
            &mut self.messages,
            Some(&self.workspace),
            self.session_id.as_deref(),
            force,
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
    ctx.messages.push(json!({ "role": "user", "content": task }));
    let tools = ctx.tool_specs();
    let stream_to_stdout =
        print_stdout_deltas.unwrap_or_else(|| jsonl.is_none() && hooks.on_text.is_none());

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
        let abort_ref = hooks.abort.as_deref();

        let mut delta_cb = |chunk: &str| {
            if let Some(sink) = jsonl.as_mut() {
                let _ = sink.message_delta(chunk);
            } else if let Some(cb) = hooks.on_text.as_mut() {
                cb(chunk);
            } else if stream_to_stdout {
                use std::io::Write;
                print!("{chunk}");
                let _ = std::io::stdout().flush();
            }
        };

        let resp = match llm::chat_stream(&ep, &ctx.messages, &tools, Some(&mut delta_cb), abort_ref)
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
        if resp.usage.is_some() {
            ctx.last_usage = resp.usage.clone();
        }
        ctx.messages.push(resp.to_assistant_message());

        if resp.tool_calls.is_empty() {
            if let Some(sink) = jsonl.as_mut() {
                let _ = sink.message_completed(&resp.content, "completed");
            } else if stream_to_stdout && !resp.content.ends_with('\n') && !resp.content.is_empty()
            {
                println!();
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

        for ((id, name, _), (ok, content)) in parsed_calls.iter().zip(results.into_iter()) {
            if let Some(sink) = jsonl.as_ref() {
                if ok {
                    let _ = sink.tool_completed(id, name, &content);
                } else {
                    let _ = sink.tool_failed(id, name, &content);
                }
            }
            if let Some(cb) = hooks.on_tool_result.as_mut() {
                cb(id, name, ok, &content);
            } else if jsonl.is_none() && hooks.on_text.is_none() {
                eprintln!("[tool] {name}");
            }
            ctx.messages.push(json!({
                "role": "tool",
                "tool_call_id": id,
                "content": content
            }));
        }
        if was_aborted {
            return Ok(("".into(), "cancelled"));
        }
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
    Err("max iterations reached".into())
}

fn can_run_in_parallel(ctx: &AgentRuntimeContext, name: &str, args: &Value) -> bool {
    if !tools::is_read_only_tool(name) || LspManager::is_lsp_tool(name) {
        return false;
    }
    if let Ok(layers) = crate::policy_cmd::load_policy_layers_struct(&ctx.workspace, None) {
        let eval = crate::policy_cmd::evaluate_tool_call_in_workspace(
            &layers,
            Some(&ctx.workspace),
            name,
            args,
            false,
            true,
        );
        if eval.decision != "ALLOW" {
            return false;
        }
    }
    true
}

async fn execute_tool_batch(
    ctx: &mut AgentRuntimeContext,
    calls: &[(String, String, Result<Value, String>)],
    headless: bool,
    hooks: &mut TurnHooks,
) -> (Vec<(bool, String)>, bool) {
    let mut out: Vec<Option<(bool, String)>> = vec![None; calls.len()];
    let mut parallel_indices = Vec::new();
    let mut sequential_indices = Vec::new();

    for (idx, (_, name, arg_res)) in calls.iter().enumerate() {
        match arg_res {
            Err(e) => {
                out[idx] = Some((false, format!("error: {e}")));
            }
            Ok(args) => {
                if can_run_in_parallel(ctx, name, args) {
                    parallel_indices.push(idx);
                } else {
                    sequential_indices.push(idx);
                }
            }
        }
    }

    if !parallel_indices.is_empty() {
        let ws = ctx.workspace.clone();
        let auto_approve = ctx.auto_approve;
        let futs = parallel_indices.iter().filter_map(|&idx| {
            let (_, name, arg_res) = &calls[idx];
            let args_c = arg_res.as_ref().ok()?.clone();
            let ws_c = ws.clone();
            let name_c = name.clone();
            Some(async move {
                let mut dummy_pending = Vec::new();
                let res = tools::execute(
                    &ws_c,
                    &name_c,
                    &args_c,
                    auto_approve,
                    true,
                    None,
                    &mut dummy_pending,
                    None,
                )
                .await;
                let pair = match res {
                    Ok(s) => (true, s),
                    Err(e) => (false, format!("error: {e}")),
                };
                (idx, pair)
            })
        });
        for (idx, pair) in futures_util::future::join_all(futs).await {
            out[idx] = Some(pair);
        }
    }

    let mut aborted = false;
    for idx in sequential_indices {
        if hooks
            .abort
            .as_ref()
            .is_some_and(|f| f.load(Ordering::SeqCst))
        {
            aborted = true;
            break;
        }
        let (_, name, arg_res) = &calls[idx];
        let Ok(args) = arg_res.as_ref() else {
            continue;
        };
        let res = execute_one_tool(ctx, name, args, headless, hooks).await;
        let pair = match res {
            Ok(s) => (true, s),
            Err(e) => (false, format!("error: {e}")),
        };
        out[idx] = Some(pair);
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

async fn execute_one_tool(
    ctx: &mut AgentRuntimeContext,
    name: &str,
    args: &Value,
    headless: bool,
    hooks: &mut TurnHooks,
) -> Result<String, String> {
    if LspManager::is_lsp_tool(name) {
        let pre = run_tool_hooks(HookEvent::PreToolUse, name, args, &ctx.workspace).await;
        if let Some(reason) = pre.blocked {
            crate::audit_log::record_tool(&ctx.workspace, name, "HOOK_DENY", "denied", Some(&reason));
            return Err(reason);
        }
        let approve_cb = hooks
            .approve
            .as_mut()
            .map(|b| b.as_mut() as &mut (dyn FnMut(&str) -> bool + Send));
        let policy = crate::policy_cmd::enforce_tool_policy(
            &ctx.workspace,
            name,
            args,
            headless,
            ctx.auto_approve,
            approve_cb,
        );
        let policy_label = policy
            .as_ref()
            .map(|p| p.decision.as_str())
            .unwrap_or("DENY");
        if let Err(e) = &policy {
            crate::audit_log::record_tool(&ctx.workspace, name, policy_label, "denied", Some(e));
            return Err(e.clone());
        }
        let res = ctx.lsp.execute_tool(name, args).await;
        crate::audit_log::record_tool(
            &ctx.workspace,
            name,
            policy_label,
            if res.is_ok() { "ok" } else { "error" },
            res.as_ref().err().map(|s| s.as_str()),
        );
        let _ = run_tool_hooks(HookEvent::PostToolUse, name, args, &ctx.workspace).await;
        return res;
    }

    if ctx.mcp.has_tool(name) && !ctx.read_only {
        let pre = run_tool_hooks(HookEvent::PreToolUse, name, args, &ctx.workspace).await;
        if let Some(reason) = pre.blocked {
            crate::audit_log::record_tool(&ctx.workspace, name, "HOOK_DENY", "denied", Some(&reason));
            return Err(reason);
        }
        let approve_cb = hooks
            .approve
            .as_mut()
            .map(|b| b.as_mut() as &mut (dyn FnMut(&str) -> bool + Send));
        let policy = crate::policy_cmd::enforce_tool_policy(
            &ctx.workspace,
            name,
            args,
            headless,
            ctx.auto_approve,
            approve_cb,
        );
        let policy_label = policy
            .as_ref()
            .map(|p| p.decision.as_str())
            .unwrap_or("DENY");
        if let Err(e) = &policy {
            crate::audit_log::record_tool(&ctx.workspace, name, policy_label, "denied", Some(e));
            return Err(e.clone());
        }
        let res = ctx.mcp.call_tool(name, args).await;
        crate::audit_log::record_tool(
            &ctx.workspace,
            name,
            policy_label,
            if res.is_ok() { "ok" } else { "error" },
            res.as_ref().err().map(|s| s.as_str()),
        );
        let _ = run_tool_hooks(HookEvent::PostToolUse, name, args, &ctx.workspace).await;
        return res;
    }

    if let Some(plugin_tool) = crate::plugins::find_custom_tool(&ctx.workspace, name) {
        if ctx.read_only && !plugin_tool.read_only {
            return Err(format!("plugin tool {name} disabled in read-only mode"));
        }
        let pre = run_tool_hooks(HookEvent::PreToolUse, name, args, &ctx.workspace).await;
        if let Some(reason) = pre.blocked {
            crate::audit_log::record_tool(&ctx.workspace, name, "HOOK_DENY", "denied", Some(&reason));
            return Err(reason);
        }
        let approve_cb = hooks
            .approve
            .as_mut()
            .map(|b| b.as_mut() as &mut (dyn FnMut(&str) -> bool + Send));
        let policy = crate::policy_cmd::enforce_tool_policy(
            &ctx.workspace,
            name,
            args,
            headless,
            ctx.auto_approve,
            approve_cb,
        );
        let policy_label = policy
            .as_ref()
            .map(|p| p.decision.as_str())
            .unwrap_or("DENY");
        if let Err(e) = &policy {
            crate::audit_log::record_tool(&ctx.workspace, name, policy_label, "denied", Some(e));
            return Err(e.clone());
        }
        let res = crate::plugins::execute_custom_tool(&ctx.workspace, &plugin_tool, args).await;
        crate::audit_log::record_tool(
            &ctx.workspace,
            name,
            policy_label,
            if res.is_ok() { "ok" } else { "error" },
            res.as_ref().err().map(|s| s.as_str()),
        );
        let _ = run_tool_hooks(HookEvent::PostToolUse, name, args, &ctx.workspace).await;
        return res;
    }

    if name == "delegate_task" {
        let role = args
            .get("role")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "missing arg role".to_string())?
            .to_string();
        let task = args
            .get("task")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "missing arg task".to_string())?
            .to_string();
        let ro = args
            .get("readOnly")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let model = args
            .get("model")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let max_iterations = args
            .get("maxIterations")
            .and_then(|v| v.as_u64())
            .unwrap_or(15) as u32;
        let outcome = subagents::run_subagent(
            &ctx.workspace,
            &ctx.endpoint,
            subagents::SubagentRequest {
                role,
                task,
                read_only: ro,
                max_iterations,
                model,
                depth: ctx.subagent_depth,
            },
            ctx.read_only,
            ctx.auto_approve,
            hooks.abort.clone(),
        )
        .await?;
        return Ok(format!(
            "[Subagent {} | model={}]\n{}",
            outcome.role, outcome.model, outcome.output
        ));
    }

    let approve_cb = hooks
        .approve
        .as_mut()
        .map(|b| b.as_mut() as &mut (dyn FnMut(&str) -> bool + Send));
    tools::execute(
        &ctx.workspace,
        name,
        args,
        ctx.auto_approve,
        headless,
        approve_cb,
        &mut ctx.pending_edits,
        Some(&ctx.mcp),
    )
    .await
}