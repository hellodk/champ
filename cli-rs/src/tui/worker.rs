//! TUI background worker, slash command handler, terminal event loop, and line REPL.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use crate::agent::jobs::JobManager;
use crate::agent::llm::list_configured_models;
use crate::agent::runtime_lifecycle::{InterfaceKind, RuntimeLifecycle, TerminalStatus};
use crate::agent::tool_preview::ApprovalRequest;
use crate::agent::{self, AgentRuntimeContext, TurnHooks};
use crate::args::Flags;

use super::cockpit_render;
use super::render::draw_ui;
use super::state::{
    format_lsp_details, format_lsp_summary, format_mcp_details, format_mcp_summary,
    route_label_from_state, transcript_items_from_messages, OnboardModelRow, OnboardProbeSnapshot,
    OnboardSavedInfo, SharedPendingModelSwitch, TuiState, TuiTheme, WorkerCmd, WorkerEvent,
};

fn emit_model_switch_success(
    ep: &crate::agent::llm::LlmEndpoint,
    tokens_est: usize,
    mode_label: String,
    ev_tx: &mpsc::Sender<WorkerEvent>,
    mid_turn: bool,
) {
    let clean_model = super::state::format_model_display_name(&ep.model);
    let _ = ev_tx.send(WorkerEvent::ActiveEndpointChanged {
        endpoint_id: ep.id.clone(),
    });
    spawn_probe_single_endpoint(ep.clone(), ev_tx.clone());
    let suffix = if mid_turn { " (mid-turn)" } else { "" };
    let _ = ev_tx.send(WorkerEvent::Info(format!(
        "Switched to {}/{} (ctx={} tokens){suffix}",
        ep.kind.as_str(),
        clean_model,
        ep.capabilities.context_window
    )));
    let _ = ev_tx.send(WorkerEvent::SlashFinished {
        provider: ep.kind.as_str().to_string(),
        model: ep.model.clone(),
        context_window: ep.capabilities.context_window,
        tokens_est,
        mode_label,
        route_label: route_label_from_state(),
    });
}

fn apply_live_model_switch(
    ctx: &mut AgentRuntimeContext,
    ev_tx: &mpsc::Sender<WorkerEvent>,
    target: &str,
    seq: Option<u64>,
) {
    match ctx.switch_model(target) {
        Ok(ep) => {
            emit_model_switch_success(
                &ep,
                ctx.token_calibration
                    .estimate_messages_tokens(&ctx.messages),
                current_mode_label(ctx),
                ev_tx,
                false,
            );
        }
        Err(e) => {
            let _ = ev_tx.send(WorkerEvent::Info(format!("model switch failed: {e}")));
        }
    }
    if let Some(seq) = seq {
        let _ = ev_tx.send(WorkerEvent::ModelSwitchAck { seq });
    }
}

pub fn parse_bang_shell_command(raw: &str) -> Option<Result<&str, &'static str>> {
    let trimmed = raw.trim();
    let rest = trimmed.strip_prefix('!')?;
    let cmd = rest.trim();
    if cmd.is_empty() {
        Some(Err("Usage: !<shell command>"))
    } else {
        Some(Ok(cmd))
    }
}

pub async fn execute_local_bang_command(
    ctx: &mut AgentRuntimeContext,
    shell_cmd: &str,
    headless: bool,
    approve_cb: Option<&mut (dyn FnMut(&ApprovalRequest) -> bool + Send)>,
) -> Result<String, String> {
    if ctx.read_only {
        let allow_ro_ssh = ctx.ssh_target.is_some()
            && crate::remote_ssh::is_safe_read_only_diagnostic_cmd(shell_cmd);
        if !allow_ro_ssh {
            return Err(
                "Shell execution (!cmd) is disabled in read-only mode (only safe read-only diagnostic commands are permitted over SSH)."
                    .to_string(),
            );
        }
    }
    let args = serde_json::json!({ "command": shell_cmd });
    if let Some(ssh_target) = ctx.ssh_target.clone() {
        let (policy_label, effective_args, pre_ctx) =
            crate::agent::tools::preflight_hooks_and_policy(
                &ctx.workspace,
                &ctx.session_policy_rules,
                "run_terminal_cmd",
                &args,
                headless,
                ctx.auto_approve,
                true,
                approve_cb,
                ctx.allowed_write_paths.as_deref(),
            )
            .await?;
        let cmd_str = effective_args
            .get("command")
            .and_then(|v| v.as_str())
            .unwrap_or(shell_cmd)
            .to_string();
        let run_res = tokio::task::spawn_blocking(move || {
            crate::remote_ssh::exec_remote_command(&ssh_target, &cmd_str)
        })
        .await
        .map_err(|e| format!("SSH shell task failed: {e}"))?;
        return crate::agent::tools::finish_hooked_tool(
            &ctx.workspace,
            "run_terminal_cmd",
            &effective_args,
            &policy_label,
            pre_ctx,
            run_res,
        )
        .await;
    }
    crate::agent::tools::execute_with_session_rules_and_writes(
        &ctx.workspace,
        "run_terminal_cmd",
        &args,
        ctx.auto_approve,
        headless,
        &ctx.session_policy_rules,
        approve_cb,
        &mut ctx.pending_edits,
        None,
        ctx.allowed_write_paths.as_deref(),
    )
    .await
}

async fn handle_slash_command(ctx: &mut AgentRuntimeContext, raw: &str) -> String {
    handle_slash_command_with_events(ctx, raw, None)
        .await
        .unwrap_or_default()
}

async fn handle_slash_command_with_events(
    ctx: &mut AgentRuntimeContext,
    raw: &str,
    ev_tx: Option<&mpsc::Sender<WorkerEvent>>,
) -> Option<String> {
    let mut parts = raw.trim().splitn(2, char::is_whitespace);
    let cmd = parts.next().unwrap_or("");
    let arg = parts.next().unwrap_or("").trim();

    match cmd {
        "/help" => Some(
            [
                "Commands:",
                "  /model <provider/model|model>   Switch model mid-session",
                "  /mode <read-only|supervised|autonomous>  Switch permission mode",
                "  /compact                        Compact context window now",
                "  /session <id>                   Load/resume saved session",
                "  /fork [new-id]                  Branch current session into a new SQLite session",
                "  /rename <title>                 Rename current session in SQLite store",
                "  /search-sessions <query>        Full-text search across saved sessions",
                "  /rewind [checkpoint-id]         Restore file/git checkpoint + conversation turn",
                "  /plan                           Open task plan modal",
                "  /memory [list|show|save|rm]     Inspect or manage persistent memory bank",
                "  /commit [message]               Commit last turn's agent edits safely (Conventional Commits)",
                "  /diff [path]                    Show working tree git diff",
                "  /details                        Open workspace context drawer",
                "  /skill <name>                   Inject skill instructions",
                "  /skills                         List available skills",
                "  /mcp                            Show MCP servers & tool counts",
                "  /lsp                            Show LSP server status",
                "  /plugins                        List loaded plugins",
                "  /jobs                           List background jobs",
                "  /clear                          Clear conversation context",
                "  /quit                           Exit",
                "  !<shell command>                Run local shell command directly",
            ]
            .join("\n"),
        ),
        "/rewind" => {
            let cp = if arg.is_empty() { None } else { Some(arg) };
            match ctx.rewind_last_turn(cp) {
                Ok(files) => {
                    if let Some(tx) = ev_tx {
                        let _ = tx.send(WorkerEvent::Rewound {
                            restored_files: files,
                            items: transcript_items_from_messages(&ctx.messages),
                        });
                        return None;
                    }
                    if files.is_empty() {
                        Some("Rewound conversation turn cleanly.".into())
                    } else {
                        Some(format!("Rewound turn and restored: {}", files.join(", ")))
                    }
                }
                Err(e) => Some(format!("rewind failed: {e}")),
            }
        }
        "/allow-session" => {
            if arg.is_empty() {
                Some("usage: /allow-session <tool>".into())
            } else {
                ctx.allow_tool_for_session(arg);
                Some(format!("Session allow rule added for {arg}"))
            }
        }
        "/memory" => Some(crate::memory_bank::handle_memory_slash(&ctx.workspace, arg)),
        "/diff" => Some(crate::agent::git_diff_for_slash(&ctx.workspace, arg).await),
        "/commit" => {
            let paths = ctx.last_turn_edited_paths.clone();
            if paths.is_empty() {
                Some("No agent-modified files from the last turn to commit.".into())
            } else {
                let allow_dirty = std::env::var("CHAMP_COMMIT_ALLOW_DIRTY")
                    .ok()
                    .is_some_and(|v| v.trim() == "1" || v.eq_ignore_ascii_case("true"));
                let explicit = if arg.is_empty() { None } else { Some(arg) };
                match crate::agent::commit_agent_changes_with_options(
                    &ctx.workspace,
                    &paths,
                    &ctx.last_turn_task,
                    &ctx.last_turn_pre_dirty,
                    allow_dirty,
                    explicit,
                )
                .await
                {
                    Ok((sha, subject)) => Some(format!("Committed {sha}: {subject}")),
                    Err(e) => Some(format!("commit failed: {e}")),
                }
            }
        }
        "/allow-shell-prefix" => {
            if arg.is_empty() {
                Some("usage: /allow-shell-prefix <command>".into())
            } else if let Some(rule) = ctx.allow_shell_prefix_for_session(arg) {
                Some(format!("Session shell prefix allow rule added: {}", rule.target))
            } else {
                Some("cannot build safe session prefix rule for that command".into())
            }
        }
        "/model" => {
            if arg.is_empty() {
                let models = list_configured_models();
                if models.is_empty() {
                    Some(format!(
                        "Current: {}/{}",
                        ctx.endpoint.kind.as_str(),
                        ctx.endpoint.model
                    ))
                } else {
                    Some(
                        models
                            .iter()
                            .map(|m| format!("{}/{}", m.provider, m.model))
                            .collect::<Vec<_>>()
                            .join("\n"),
                    )
                }
            } else {
                match ctx.switch_model(arg) {
                    Ok(ep) => {
                        let clean_model = super::state::format_model_display_name(&ep.model);
                        if let Some(tx) = ev_tx {
                            let _ = tx.send(WorkerEvent::ActiveEndpointChanged {
                                endpoint_id: ep.id.clone(),
                            });
                            spawn_probe_single_endpoint(ep.clone(), tx.clone());
                        }
                        Some(format!(
                            "Switched to {}/{} (ctx={} tokens)",
                            ep.kind.as_str(),
                            clean_model,
                            ep.capabilities.context_window
                        ))
                    }
                    Err(e) => Some(format!("model switch failed: {e}")),
                }
            }
        }
        "/mode" => match ctx.set_permission_profile(arg) {
            Ok(()) => {
                ctx.session_policy_rules.clear();
                Some(format!("Permission profile set to {arg}"))
            }
            Err(e) => Some(e),
        },
        "/ssh" => {
            let trimmed_arg = arg.trim();
            if trimmed_arg.is_empty() || trimmed_arg == "status" {
                match &ctx.ssh_target {
                    Some(t) => Some(format!(
                        "Active SSH target: {} (remote path: {}, mounted: {})",
                        t.display_uri,
                        t.remote_path,
                        t.is_mounted()
                    )),
                    None => Some("No active SSH target (operating on local workspace).".into()),
                }
            } else if matches!(trimmed_arg, "off" | "disconnect" | "local") {
                let prev = ctx.ssh_target.take();
                match prev {
                    Some(t) => Some(format!(
                        "Disconnected from {} (back to local workspace).",
                        t.display_uri
                    )),
                    None => Some("Already operating on local workspace.".into()),
                }
            } else {
                match crate::remote_ssh::parse_ssh_workspace_spec(trimmed_arg) {
                    Ok(spec) => match crate::remote_ssh::probe_ssh_connection(&spec) {
                        Ok(metrics) if metrics.connected => {
                            let uri = spec.display_uri.clone();
                            let rpath = spec.remote_path.clone();
                            let rtt = metrics.latency_ms;
                            ctx.append_system_instruction(&format!(
                                "Switched remote SSH workspace to: {uri} (remote path: {rpath}; connected over SSH transport)"
                            ));
                            ctx.ssh_target = Some(spec);
                            Some(format!("Switched SSH target to {uri} ({rtt}ms RTT)."))
                        }
                        Ok(metrics) => Some(format!(
                            "Failed to connect to {}: {}",
                            spec.display_uri,
                            metrics
                                .last_error
                                .unwrap_or_else(|| "SSH unreachable".into())
                        )),
                        Err(dep) => Some(crate::remote_ssh::format_dependency_error_message(&dep)),
                    },
                    Err(e) => Some(format!("Invalid SSH target '{trimmed_arg}': {e}")),
                }
            }
        }
        "/compact" => {
            let report = ctx.compact(true).await;
            if report.compacted {
                Some(format!(
                    "Compacted {} messages ({} -> {} est. tokens): {}",
                    report.dropped_count, report.tokens_before, report.tokens_after, report.summary
                ))
            } else {
                Some("Nothing to compact yet.".into())
            }
        }
        "/session" | "/sessions" => {
            if arg.is_empty() {
                Some(
                    crate::session::sessions_report(&ctx.workspace)
                        .unwrap_or_else(|e| format!("error: {e}")),
                )
            } else {
                match ctx.load_session(arg) {
                    Ok(n) => {
                        if let Some(tx) = ev_tx {
                            let _ = tx.send(WorkerEvent::SessionLoaded {
                                session_id: arg.to_string(),
                                items: transcript_items_from_messages(&ctx.messages),
                            });
                            return None;
                        }
                        Some(format!("Resumed session '{arg}' ({n} messages)."))
                    }
                    Err(e) => Some(format!("error: {e}")),
                }
            }
        }
        "/fork" => {
            let Some(src_id) = ctx.session_id.clone() else {
                return Some("No active session to fork.".into());
            };
            let new_id = if arg.is_empty() {
                format!("{src_id}-fork-{}", crate::security::random_hex(3))
            } else {
                arg.to_string()
            };
            match crate::storage::open_workspace_store(&ctx.workspace) {
                Ok(store) => {
                    use crate::storage::SessionStore as _;
                    let _ = store.import_legacy_jsonl_dir(&ctx.workspace);
                    match store.fork_session(&src_id, &new_id) {
                        Ok(rec) => {
                            ctx.session_id = Some(rec.id.clone());
                            Some(format!(
                                "Forked session '{src_id}' -> '{}' ({} messages).",
                                rec.id, rec.message_count
                            ))
                        }
                        Err(e) => Some(format!("fork failed: {e}")),
                    }
                }
                Err(e) => Some(format!("session store error: {e}")),
            }
        }
        "/rename" => {
            let Some(sid) = ctx.session_id.clone() else {
                return Some("No active session to rename.".into());
            };
            if arg.is_empty() {
                return Some("usage: /rename <new title>".into());
            }
            match crate::storage::open_workspace_store(&ctx.workspace) {
                Ok(store) => {
                    use crate::storage::SessionStore as _;
                    let _ = store.upsert_session(&sid, Some(arg), None, Some(&ctx.endpoint.model));
                    match store.rename_session(&sid, arg) {
                        Ok(true) => Some(format!("Renamed session '{sid}' to \"{arg}\".")),
                        Ok(false) => Some(format!("Session not found: {sid}")),
                        Err(e) => Some(format!("rename failed: {e}")),
                    }
                }
                Err(e) => Some(format!("session store error: {e}")),
            }
        }
        "/search-sessions" => {
            if arg.is_empty() {
                return Some("usage: /search-sessions <query>".into());
            }
            match crate::storage::open_workspace_store(&ctx.workspace) {
                Ok(store) => {
                    use crate::storage::SessionStore as _;
                    let _ = store.import_legacy_jsonl_dir(&ctx.workspace);
                    match store.search_sessions(arg, 10) {
                        Ok(hits) if hits.is_empty() => Some("No matching session messages found.".into()),
                        Ok(hits) => Some(
                            hits.iter()
                                .map(|h| format!("{} [seq {}]: {}", h.session_id, h.message_seq, h.snippet))
                                .collect::<Vec<_>>()
                                .join("\n"),
                        ),
                        Err(e) => Some(format!("search failed: {e}")),
                    }
                }
                Err(e) => Some(format!("session store error: {e}")),
            }
        }
        "/skill" => {
            if arg.is_empty() {
                Some("usage: /skill <name> [input]".into())
            } else {
                let (skill_name, rest) = arg
                    .split_once(char::is_whitespace)
                    .map(|(n, r)| (n.trim(), r.trim()))
                    .unwrap_or((arg.trim(), ""));
                if let Some(sk) = crate::skills::resolve_skill(&ctx.workspace, skill_name, false) {
                    ctx.activate_skill_with_input(&sk, (!rest.is_empty()).then_some(rest));
                    Some(format!("Activated skill /{}", sk.name))
                } else {
                    Some(format!("Skill not found: {skill_name}"))
                }
            }
        }
        "/skills" => {
            let loaded = crate::skills::load_cli_skills(&ctx.workspace, false, None);
            Some(crate::skills::format_skill_list(&loaded.skills))
        }
        "/mcp" => {
            let statuses = ctx.mcp.statuses();
            if statuses.is_empty() {
                Some("No MCP servers configured.".into())
            } else {
                Some(format_mcp_details(&statuses).join("\n"))
            }
        }
        "/lsp" => {
            let statuses = ctx.lsp.statuses().await;
            if statuses.is_empty() {
                Some("No LSP servers configured.".into())
            } else {
                Some(format_lsp_details(&statuses).join("\n"))
            }
        }
        "/plugins" => {
            let (_, out, _) =
                crate::plugins::run_plugin_cli(&ctx.workspace, &["plugin".into(), "list".into()]);
            Some(out.trim_end().to_string())
        }
        "/jobs" => {
            let jobs = JobManager::global().list(Some(&ctx.workspace));
            if jobs.is_empty() {
                Some("No background jobs.".into())
            } else {
                Some(
                    jobs.iter()
                        .map(|j| format!("{} [{}] {:?}", j.id, j.status, j.pid))
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
            }
        }
        "/kill-job" => {
            if arg.is_empty() {
                Some("usage: /kill-job <id>".into())
            } else {
                match JobManager::global().kill_in_workspace(&ctx.workspace, arg) {
                    Ok(s) => Some(format!("Killed job {} (status={}).", s.id, s.status)),
                    Err(e) => Some(format!("kill failed: {e}")),
                }
            }
        }
        "/clear" => {
            ctx.reset_conversation();
            if let Some(tx) = ev_tx {
                let _ = tx.send(WorkerEvent::ConversationCleared);
                return None;
            }
            Some("Cleared conversation history.".into())
        }
        other => {
            let skill_name = other.trim_start_matches('/');
            if let Some(sk) = crate::skills::resolve_skill(&ctx.workspace, skill_name, false) {
                ctx.activate_skill_with_input(&sk, (!arg.is_empty()).then_some(arg));
                Some(format!("Activated skill /{}", sk.name))
            } else {
                Some(format!("Unknown command: {other} (try /help)"))
            }
        }
    }
}

fn emit_integrations_sync(
    ctx: &AgentRuntimeContext,
    rt: &tokio::runtime::Handle,
    ev_tx: &mpsc::Sender<WorkerEvent>,
) {
    let mcp_statuses = ctx.mcp.statuses();
    let lsp_statuses = rt.block_on(ctx.lsp.statuses());
    let lsp_diagnostics = rt.block_on(ctx.lsp.diagnostics_snapshot_all());
    let _ = ev_tx.send(WorkerEvent::IntegrationsSync {
        mcp_summary: format_mcp_summary(&mcp_statuses),
        lsp_summary: format_lsp_summary(&lsp_statuses),
        mcp_details: format_mcp_details(&mcp_statuses),
        lsp_details: format_lsp_details(&lsp_statuses),
    });
    let _ = ev_tx.send(WorkerEvent::LspDiagnosticsSync {
        snapshot: lsp_diagnostics,
    });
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
        let _ = execute!(
            out,
            DisableMouseCapture,
            DisableBracketedPaste,
            LeaveAlternateScreen,
            crossterm::terminal::SetTitle(""),
            crossterm::cursor::SetCursorStyle::DefaultUserShape,
            crossterm::cursor::Show
        );
    }
}

fn spawn_probe_single_endpoint(
    llm_ep: crate::agent::providers::LlmEndpoint,
    ev_tx: mpsc::Sender<WorkerEvent>,
) {
    let id = llm_ep.id.clone();
    std::thread::spawn(move || {
        let status = match crate::doctor_cmd::probe_llm_health(&llm_ep) {
            Ok((latency_ms, _)) => super::state::EndpointHealthStatus::Online { latency_ms },
            Err(reason) => {
                let lower = reason.to_ascii_lowercase();
                if lower.contains("401") || lower.contains("403") || lower.contains("unauth") {
                    super::state::EndpointHealthStatus::AuthError(reason)
                } else {
                    super::state::EndpointHealthStatus::Offline(reason)
                }
            }
        };
        let _ = ev_tx.send(WorkerEvent::EndpointHealthUpdate {
            endpoint_id: id,
            status,
        });
    });
}

fn spawn_probe_all_endpoints(ev_tx: mpsc::Sender<WorkerEvent>) {
    let Ok(doc) = crate::config_cmd::read_providers_document() else {
        return;
    };
    let Some(arr) = doc.get("endpoints").and_then(|v| v.as_array()).cloned() else {
        return;
    };
    for ep in arr {
        let Some(id) = ep.get("id").and_then(|v| v.as_str()).map(|s| s.to_string()) else {
            continue;
        };
        let enabled = ep.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
        if !enabled {
            let _ = ev_tx.send(WorkerEvent::EndpointHealthUpdate {
                endpoint_id: id,
                status: super::state::EndpointHealthStatus::Disabled,
            });
            continue;
        }
        let provider_str = ep
            .get("provider")
            .and_then(|v| v.as_str())
            .unwrap_or("openai-compatible");
        let kind = crate::agent::providers::ProviderKind::parse(provider_str);
        let base_url = ep
            .get("baseUrl")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| kind.default_base_url())
            .to_string();
        let api_key = crate::agent::providers::resolve_credential(&ep, kind);
        let llm_ep = crate::agent::providers::LlmEndpoint {
            id: id.clone(),
            name: String::new(),
            kind,
            base_url,
            api_key,
            model: String::new(),
            capabilities: crate::agent::providers::ModelCapabilities::default(),
        };
        let tx = ev_tx.clone();
        std::thread::spawn(move || {
            let status = match crate::doctor_cmd::probe_llm_health(&llm_ep) {
                Ok((latency_ms, _)) => super::state::EndpointHealthStatus::Online { latency_ms },
                Err(reason) => {
                    let lower = reason.to_ascii_lowercase();
                    if lower.contains("401") || lower.contains("403") || lower.contains("unauth") {
                        super::state::EndpointHealthStatus::AuthError(reason)
                    } else {
                        super::state::EndpointHealthStatus::Offline(reason)
                    }
                }
            };
            let _ = tx.send(WorkerEvent::EndpointHealthUpdate {
                endpoint_id: id,
                status,
            });
        });
    }
}

pub fn probe_rows_from_models(models: &[serde_json::Value]) -> Vec<OnboardModelRow> {
    let mut rows = vec![OnboardModelRow {
        id: "auto".into(),
        is_auto: true,
        caps: vec!["chat".into(), "tools".into()],
        embed_only: false,
    }];
    for m in models {
        let id = m
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if id.is_empty() {
            continue;
        }
        let cs = m.get("capabilitySet");
        let chat = cs.and_then(|c| c.get("chat")).and_then(|v| v.as_str()) == Some("yes");
        let tools = cs.and_then(|c| c.get("tools")).and_then(|v| v.as_str()) == Some("yes");
        let embed = cs
            .and_then(|c| c.get("embeddings"))
            .and_then(|v| v.as_str())
            == Some("yes");
        let mut caps = Vec::new();
        if chat {
            caps.push("chat".into());
        }
        if tools {
            caps.push("tools".into());
        }
        if embed {
            caps.push("embed".into());
        }
        rows.push(OnboardModelRow {
            id: id.clone(),
            is_auto: false,
            caps,
            embed_only: embed && !chat && !tools,
        });
    }
    rows
}

pub fn execute_onboard_probe(
    url: &str,
    api_key: Option<&str>,
    api_key_env: Option<&str>,
) -> Result<OnboardProbeSnapshot, String> {
    let started = std::time::Instant::now();
    let secret = api_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            api_key_env
                .and_then(|v| std::env::var(v).ok())
                .filter(|s| !s.trim().is_empty())
        });
    let (base, probe) = crate::provider_cmd::probe_onboarding_url(url, None, secret.as_deref())?;
    if probe.models.is_empty() && probe.auth_required {
        return Ok(OnboardProbeSnapshot {
            url: base,
            protocol: probe.protocol.to_string(),
            models: Vec::new(),
            classified_models: Vec::new(),
            auth_required: true,
            error: probe.error,
            latency_ms: started.elapsed().as_millis() as u64,
        });
    }
    if probe.models.is_empty() {
        return Err(probe.error.unwrap_or_else(|| "no models discovered".into()));
    }
    Ok(OnboardProbeSnapshot {
        url: base,
        protocol: probe.protocol.to_string(),
        models: probe_rows_from_models(&probe.models),
        classified_models: probe.models,
        auth_required: probe.auth_required,
        error: None,
        latency_ms: started.elapsed().as_millis() as u64,
    })
}

pub fn execute_onboard_save(
    url: &str,
    protocol: &str,
    name: &str,
    classified_models: &[serde_json::Value],
    selected: Option<&str>,
    api_key: Option<&str>,
    api_key_env: Option<&str>,
) -> Result<crate::provider_cmd::SavedOnboardingEndpoint, String> {
    let ep_id = format!("ep_{}", crate::security::random_hex(4));
    let credential = if let Some(env_var) = api_key_env.map(str::trim).filter(|s| !s.is_empty()) {
        serde_json::json!({ "kind": "env", "name": env_var })
    } else if let Some(secret) = api_key.map(str::trim).filter(|s| !s.is_empty()) {
        let (cred, _warn) = crate::provider_cmd::store_secret_in_keyring_or_env_ref(&ep_id, secret);
        cred
    } else {
        serde_json::Value::Null
    };
    crate::provider_cmd::save_onboarded_endpoint(
        &ep_id,
        url,
        protocol,
        Some(name),
        credential,
        classified_models,
        selected,
    )
}

fn default_session_id() -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("rust_{ms}")
}

/// Wait for a synchronous UI reply channel without starving Tokio async workers.
fn wait_for_tui_reply<T>(rx: &mpsc::Receiver<T>, abort: &AtomicBool, fallback: T) -> T {
    crate::runtime::block_in_place_if_multi_thread(|| loop {
        if abort.load(Ordering::SeqCst) {
            return fallback;
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(val) => return val,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return fallback,
        }
    })
}

fn run_tui_bang_shell(
    ctx: &mut AgentRuntimeContext,
    rt_w: &tokio::runtime::Handle,
    ev_tx: &mpsc::Sender<WorkerEvent>,
    abort_worker: &Arc<AtomicBool>,
    shell_cmd: &str,
) {
    let tool_id = format!("bang-{}", default_session_id());
    let _ = ev_tx.send(WorkerEvent::ToolStart {
        id: tool_id.clone(),
        name: "run_terminal_cmd".into(),
        summary: shell_cmd.to_string(),
        path: None,
    });
    let tx_app = ev_tx.clone();
    let ab_app = Arc::clone(abort_worker);
    let mut approve_cb = move |req: &ApprovalRequest| -> bool {
        let (rtx, rrx) = mpsc::channel();
        if tx_app
            .send(WorkerEvent::ApprovalRequest {
                request: req.clone(),
                reply: rtx,
            })
            .is_err()
        {
            return false;
        }
        wait_for_tui_reply(&rrx, &ab_app, false)
    };
    let res = rt_w.block_on(execute_local_bang_command(
        ctx,
        shell_cmd,
        false,
        Some(&mut approve_cb),
    ));
    match res {
        Ok(out) => {
            let _ = ev_tx.send(WorkerEvent::ToolResult {
                id: tool_id,
                name: "run_terminal_cmd".into(),
                ok: true,
                summary: if out.trim().is_empty() {
                    "(no output)".into()
                } else {
                    out.clone()
                },
            });
            if !out.trim().is_empty() {
                let _ = ev_tx.send(WorkerEvent::Info(out));
            }
            let _ = ev_tx.send(WorkerEvent::TurnFinished {
                ok: true,
                cancelled: false,
                message: String::new(),
                provider: ctx.endpoint.kind.as_str().to_string(),
                model: ctx.endpoint.model.clone(),
                context_window: ctx.endpoint.capabilities.context_window,
                tokens_est: ctx
                    .token_calibration
                    .estimate_messages_tokens(&ctx.messages),
                mode_label: current_mode_label(ctx),
                route_label: route_label_from_state(),
            });
        }
        Err(err) => {
            let _ = ev_tx.send(WorkerEvent::ToolResult {
                id: tool_id,
                name: "run_terminal_cmd".into(),
                ok: false,
                summary: err.clone(),
            });
            let _ = ev_tx.send(WorkerEvent::TurnFinished {
                ok: false,
                cancelled: false,
                message: err,
                provider: ctx.endpoint.kind.as_str().to_string(),
                model: ctx.endpoint.model.clone(),
                context_window: ctx.endpoint.capabilities.context_window,
                tokens_est: ctx
                    .token_calibration
                    .estimate_messages_tokens(&ctx.messages),
                mode_label: current_mode_label(ctx),
                route_label: route_label_from_state(),
            });
        }
    }
}

/// Run the full-screen Ratatui TUI synchronously.
pub fn run_tui_sync(workspace: &Path, flags: &Flags) -> i32 {
    let rt = crate::runtime::shared_handle();
    let ep = match agent::resolve_flags_endpoint_in_workspace(workspace, flags) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("champ: {e}");
            return 1;
        }
    };
    let profile = match crate::policy_cmd::resolve_permission_profile_for_flags(flags) {
        Ok(profile) => profile,
        Err(error) => {
            eprintln!("champ: {error}");
            return 2;
        }
    };
    let mut ctx = rt.block_on(AgentRuntimeContext::new(
        workspace,
        ep,
        profile.read_only(),
        profile.auto_approve(),
    ));
    ctx.mode_lock_reason =
        crate::policy_cmd::permission_profile_lock_reason(flags, profile);
    if let Some(ref ssh_spec) = flags.ssh_workspace {
        if let Ok(mut target) = crate::remote_ssh::parse_ssh_workspace_spec(ssh_spec) {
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
    }
    for img_path in &flags.images {
        match crate::multimodal::load_image_attachment_in_workspace(workspace, img_path) {
            Ok(att) => ctx.pending_images.push(att),
            Err(e) => {
                eprintln!("champ: invalid --image '{img_path}': {e}");
                return 1;
            }
        }
    }
    if let Some(ref import_path) = flags.import_session {
        match crate::session::import_session_file(
            workspace,
            Path::new(import_path),
            flags.session.as_deref(),
        )
        .and_then(|sid| ctx.load_session(&sid).map(|_| ()))
        {
            Ok(()) => {}
            Err(e) => {
                eprintln!(
                    "champ: failed to import session ({})",
                    session_load_failure_reason(&e)
                );
                return 1;
            }
        }
    } else if let Some(id) = flags.session.as_deref() {
        if let Err(e) = ctx.load_session(id) {
            eprintln!(
                "champ: failed to load requested session ({})",
                session_load_failure_reason(&e)
            );
            return 1;
        }
    } else {
        ctx.session_id = Some(default_session_id());
    }

    let mut state = TuiState::new(workspace, &ctx, TuiTheme::from_flag(flags.theme.as_deref()));
    state.effective_permission_profile = profile.as_str().to_string();
    state.mode_locked_reason = crate::policy_cmd::permission_profile_lock_reason(flags, profile);
    let ssh_spec_raw = flags.ssh_workspace.clone().or_else(|| {
        let s = workspace.to_string_lossy().to_string();
        if crate::remote_ssh::is_ssh_workspace_spec(&s) {
            Some(s)
        } else {
            None
        }
    });
    if let Some(raw_ssh) = ssh_spec_raw {
        match crate::remote_ssh::parse_ssh_workspace_spec(&raw_ssh) {
            Ok(mut spec) => {
                spec.control_path = flags.ssh_control_path.as_ref().map(PathBuf::from);
                spec.mount_point = flags.ssh_mount_point.as_ref().map(PathBuf::from);
                match crate::remote_ssh::probe_ssh_connection(&spec) {
                    Ok(metrics) => {
                        if metrics.connected {
                            ctx.ssh_target = Some(spec.clone());
                        } else {
                            // Never pretend to be connected when SSH probe fails.
                            ctx.ssh_target = None;
                            state.attention_reason = metrics
                                .last_error
                                .clone()
                                .or(Some("SSH unreachable".into()));
                        }
                        state.ssh_info = Some(metrics);
                    }
                    Err(dep) => {
                        ctx.ssh_target = None;
                        state.attention_reason =
                            Some(crate::remote_ssh::format_dependency_error_message(&dep));
                    }
                }
            }
            Err(e) => {
                ctx.ssh_target = None;
                state.attention_reason = Some(format!("Invalid SSH workspace: {e}"));
            }
        }
    }
    let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCmd>();
    let (ev_tx, ev_rx) = mpsc::channel::<WorkerEvent>();
    let live_model_switch: SharedPendingModelSwitch = Arc::new(Mutex::new(None));
    state.worker_tx = Some(cmd_tx.clone());
    state.live_model_switch = Some(Arc::clone(&live_model_switch));
    let live_model_switch_worker = Arc::clone(&live_model_switch);
    let abort_flag = Arc::new(AtomicBool::new(false));
    let lifecycle = RuntimeLifecycle::with_legacy_abort(
        InterfaceKind::Tui,
        ctx.session_id.clone(),
        Arc::clone(&abort_flag),
    );
    let lifecycle_worker = Arc::clone(&lifecycle);
    let abort_worker = Arc::clone(&abort_flag);
    let max_iter = flags.max_iterations.unwrap_or(40);

    let (done_tx, done_rx) = mpsc::channel::<()>();

    let rt_w = rt.clone();
    let worker = std::thread::spawn(move || {
        emit_integrations_sync(&ctx, &rt_w, &ev_tx);
        while let Ok(cmd) = cmd_rx.recv() {
            match cmd {
                WorkerCmd::Quit => break,
                WorkerCmd::SyncIntegrations => {
                    emit_integrations_sync(&ctx, &rt_w, &ev_tx);
                }
                WorkerCmd::RunSetup => {
                    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("champ"));
                    let output = rt_w.block_on(
                        tokio::process::Command::new(exe)
                            .args(["setup", "--yes", "--ollama"])
                            .current_dir(&ctx.workspace)
                            .stdin(Stdio::null())
                            .output(),
                    );
                    let info = match output {
                        Ok(out) if out.status.success() => {
                            let stdout_s = String::from_utf8_lossy(&out.stdout);
                            let tail = stdout_s
                                .lines()
                                .rev()
                                .find(|l| !l.trim().is_empty())
                                .map(str::trim);
                            match tail {
                                Some(t) => format!("Quick setup finished: {t}"),
                                None => "Quick setup finished. Run F12 (doctor) to verify LLM + embeddings.".into(),
                            }
                        }
                        Ok(out) => {
                            let err_s = String::from_utf8_lossy(&out.stderr);
                            let detail = err_s
                                .lines()
                                .chain(String::from_utf8_lossy(&out.stdout).lines())
                                .find(|l| !l.trim().is_empty())
                                .unwrap_or("")
                                .trim()
                                .to_string();
                            if detail.is_empty() {
                                format!("Setup exited with status {}.", out.status)
                            } else {
                                format!("Setup exited with status {}: {detail}", out.status)
                            }
                        }
                        Err(e) => format!("Setup failed to start: {e}"),
                    };
                    let _ = ev_tx.send(WorkerEvent::Info(info));
                }
                WorkerCmd::Slash(s) => {
                    if let Some(info) =
                        rt_w.block_on(handle_slash_command_with_events(&mut ctx, &s, Some(&ev_tx)))
                    {
                        let _ = ev_tx.send(WorkerEvent::Info(info));
                    }
                    let _ = ev_tx.send(WorkerEvent::SlashFinished {
                        provider: ctx.endpoint.kind.as_str().to_string(),
                        model: ctx.endpoint.model.clone(),
                        context_window: ctx.endpoint.capabilities.context_window,
                        tokens_est: ctx
                            .token_calibration
                            .estimate_messages_tokens(&ctx.messages),
                        mode_label: current_mode_label(&ctx),
                        route_label: route_label_from_state(),
                    });
                    emit_integrations_sync(&ctx, &rt_w, &ev_tx);
                }
                WorkerCmd::ResumeSession { id, path } => {
                    match ctx.load_session_from_path(&id, &path) {
                        Ok(_) => {
                            let _ = ev_tx.send(WorkerEvent::SessionLoaded {
                                session_id: id,
                                items: transcript_items_from_messages(&ctx.messages),
                            });
                        }
                        Err(e) => {
                            let _ = ev_tx.send(WorkerEvent::Info(format!("error: {e}")));
                        }
                    }
                    let _ = ev_tx.send(WorkerEvent::SlashFinished {
                        provider: ctx.endpoint.kind.as_str().to_string(),
                        model: ctx.endpoint.model.clone(),
                        context_window: ctx.endpoint.capabilities.context_window,
                        tokens_est: ctx
                            .token_calibration
                            .estimate_messages_tokens(&ctx.messages),
                        mode_label: current_mode_label(&ctx),
                        route_label: route_label_from_state(),
                    });
                    emit_integrations_sync(&ctx, &rt_w, &ev_tx);
                }
                WorkerCmd::Shell(shell_cmd) => {
                    run_tui_bang_shell(&mut ctx, &rt_w, &ev_tx, &abort_worker, &shell_cmd);
                    emit_integrations_sync(&ctx, &rt_w, &ev_tx);
                }
                WorkerCmd::Prompt(prompt) => {
                    if let Some(parsed_shell) = parse_bang_shell_command(&prompt) {
                        match parsed_shell {
                            Ok(shell_cmd) => {
                                run_tui_bang_shell(
                                    &mut ctx,
                                    &rt_w,
                                    &ev_tx,
                                    &abort_worker,
                                    shell_cmd,
                                );
                            }
                            Err(usage) => {
                                let _ = ev_tx.send(WorkerEvent::Info(usage.to_string()));
                                let _ = ev_tx.send(WorkerEvent::TurnFinished {
                                    ok: true,
                                    cancelled: false,
                                    message: String::new(),
                                    provider: ctx.endpoint.kind.as_str().to_string(),
                                    model: ctx.endpoint.model.clone(),
                                    context_window: ctx.endpoint.capabilities.context_window,
                                    tokens_est: ctx
                                        .token_calibration
                                        .estimate_messages_tokens(&ctx.messages),
                                    mode_label: current_mode_label(&ctx),
                                    route_label: route_label_from_state(),
                                });
                            }
                        }
                        emit_integrations_sync(&ctx, &rt_w, &ev_tx);
                        continue;
                    }
                    let Ok(turn_guard) = lifecycle_worker.begin_turn() else {
                        continue;
                    };
                    let active_switch_seq: Arc<Mutex<Option<u64>>> = Arc::new(Mutex::new(None));
                    let mode_for_switch = current_mode_label(&ctx);
                    let tokens_for_switch = ctx
                        .token_calibration
                        .estimate_messages_tokens(&ctx.messages);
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
                        on_tool_output: Some(std::sync::Arc::new({
                            let tx = ev_tx.clone();
                            move |tool_id, _name, chunk| {
                                let _ = tx.send(WorkerEvent::ToolOutput {
                                    id: tool_id.to_string(),
                                    chunk: chunk.to_string(),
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
                        on_delegated_agent: Some(Box::new({
                            let tx = ev_tx.clone();
                            move |parent_tool_id, role, task, event| {
                                let _ = tx.send(WorkerEvent::DelegatedAgent {
                                    parent_tool_id: parent_tool_id.to_string(),
                                    role: role.to_string(),
                                    task: task.to_string(),
                                    event,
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
                            let ab = Arc::clone(&abort_worker);
                            move |question, options| {
                                let (rtx, rrx) = mpsc::channel();
                                if tx
                                    .send(WorkerEvent::AskUserRequest {
                                        question: question.to_string(),
                                        options: options.to_vec(),
                                        reply: rtx,
                                    })
                                    .is_err()
                                {
                                    return None;
                                }
                                wait_for_tui_reply(&rrx, &ab, None)
                            }
                        })),
                        approve: Some(Box::new({
                            let tx = ev_tx.clone();
                            let ab = Arc::clone(&abort_worker);
                            move |req| {
                                let (rtx, rrx) = mpsc::channel();
                                if tx
                                    .send(WorkerEvent::ApprovalRequest {
                                        request: req.clone(),
                                        reply: rtx,
                                    })
                                    .is_err()
                                {
                                    return false;
                                }
                                wait_for_tui_reply(&rrx, &ab, false)
                            }
                        })),
                        take_pending_model_switch: Some(Box::new({
                            let slot = Arc::clone(&live_model_switch_worker);
                            let seq_slot = Arc::clone(&active_switch_seq);
                            move || {
                                let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
                                let (seq, target) = guard.take()?;
                                let mut sguard = seq_slot.lock().unwrap_or_else(|e| e.into_inner());
                                *sguard = Some(seq);
                                Some(target)
                            }
                        })),
                        on_model_switched: Some(Box::new({
                            let tx = ev_tx.clone();
                            let seq_slot = Arc::clone(&active_switch_seq);
                            let mode_label = mode_for_switch.clone();
                            move |res| {
                                let seq = {
                                    let mut sguard =
                                        seq_slot.lock().unwrap_or_else(|e| e.into_inner());
                                    sguard.take()
                                };
                                match res {
                                    Ok(ep) => emit_model_switch_success(
                                        ep,
                                        tokens_for_switch,
                                        mode_label.clone(),
                                        &tx,
                                        true,
                                    ),
                                    Err(err) => {
                                        let _ = tx.send(WorkerEvent::Info(format!(
                                            "model switch failed: {err}"
                                        )));
                                    }
                                }
                                if let Some(seq) = seq {
                                    let _ = tx.send(WorkerEvent::ModelSwitchAck { seq });
                                }
                            }
                        })),
                        abort: Some(turn_guard.abort_flag()),
                        cancel: Some(turn_guard.cancel_handle()),
                        take_steering_messages: None,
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
                            let terminal =
                                TerminalStatus::from_loop_status(status, turn_guard.is_cancelled());
                            let effective = turn_guard.finish(terminal);
                            let is_cancelled = effective == TerminalStatus::Cancelled;
                            if !is_cancelled {
                                let _ = crate::session_log::append_agent_turn(
                                    &ctx.workspace,
                                    ctx.session_id.as_deref(),
                                    &ctx.endpoint.model,
                                    &prompt,
                                    &reply,
                                );
                            }
                            let _ = ev_tx.send(WorkerEvent::TurnFinished {
                                ok: !is_cancelled,
                                cancelled: is_cancelled,
                                message: if is_cancelled {
                                    "Turn cancelled.".into()
                                } else {
                                    reply
                                },
                                provider: ctx.endpoint.kind.as_str().to_string(),
                                model: ctx.endpoint.model.clone(),
                                context_window: ctx.endpoint.capabilities.context_window,
                                tokens_est: ctx
                                    .token_calibration
                                    .estimate_messages_tokens(&ctx.messages),
                                mode_label: current_mode_label(&ctx),
                                route_label: route_label_from_state(),
                            });
                        }
                        Err(e) => {
                            let is_cancelled =
                                e.eq_ignore_ascii_case("aborted") || turn_guard.is_cancelled();
                            let _ = turn_guard.finish(if is_cancelled {
                                TerminalStatus::Cancelled
                            } else {
                                TerminalStatus::Failed
                            });
                            let _ = ev_tx.send(WorkerEvent::TurnFinished {
                                ok: false,
                                cancelled: is_cancelled,
                                message: e,
                                provider: ctx.endpoint.kind.as_str().to_string(),
                                model: ctx.endpoint.model.clone(),
                                context_window: ctx.endpoint.capabilities.context_window,
                                tokens_est: ctx
                                    .token_calibration
                                    .estimate_messages_tokens(&ctx.messages),
                                mode_label: current_mode_label(&ctx),
                                route_label: route_label_from_state(),
                            });
                        }
                    }
                    // Apply any model switch queued during the final step of this turn
                    // right after TurnFinished so failed/cancelled turns don't taint the
                    // newly selected endpoint's health status.
                    let deferred_switch = {
                        let mut guard = live_model_switch_worker
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        guard.take()
                    };
                    if let Some((seq, target)) = deferred_switch {
                        apply_live_model_switch(&mut ctx, &ev_tx, &target, Some(seq));
                    }
                    emit_integrations_sync(&ctx, &rt_w, &ev_tx);
                }
                WorkerCmd::SetMode {
                    read_only,
                    auto_approve,
                } => {
                    ctx.read_only = read_only;
                    ctx.auto_approve = auto_approve;
                    ctx.permission_profile = if read_only {
                        crate::policy_cmd::PermissionProfile::ReadOnly
                    } else if auto_approve {
                        crate::policy_cmd::PermissionProfile::Autonomous
                    } else {
                        crate::policy_cmd::PermissionProfile::Supervised
                    };
                }
                WorkerCmd::OnboardProbe {
                    url,
                    api_key,
                    api_key_env,
                } => {
                    let result = std::thread::spawn(move || {
                        execute_onboard_probe(&url, api_key.as_deref(), api_key_env.as_deref())
                    })
                    .join();
                    match result {
                        Ok(Ok(snap)) => {
                            let _ = ev_tx.send(WorkerEvent::OnboardProbeResult(Ok(snap)));
                        }
                        Ok(Err(e)) => {
                            let _ = ev_tx.send(WorkerEvent::OnboardProbeResult(Err(e)));
                        }
                        Err(_) => {
                            let _ = ev_tx.send(WorkerEvent::OnboardProbeResult(Err(
                                "probe thread failed".into(),
                            )));
                        }
                    }
                }
                WorkerCmd::OnboardSave {
                    url,
                    protocol,
                    name,
                    classified_models,
                    selected,
                    api_key,
                    api_key_env,
                } => {
                    let result = execute_onboard_save(
                        &url,
                        &protocol,
                        &name,
                        &classified_models,
                        selected.as_deref(),
                        api_key.as_deref(),
                        api_key_env.as_deref(),
                    );
                    match result {
                        Ok(saved) => {
                            let target = format!("{}/{}", saved.endpoint_id, saved.selected_model);
                            let _ = ctx.switch_model(&target);
                            let info = OnboardSavedInfo {
                                summary: format!(
                                    "Onboarded {} ({}) — active: {}/{}",
                                    saved.name,
                                    saved.base_url,
                                    ctx.endpoint.kind.as_str(),
                                    ctx.endpoint.model
                                ),
                                provider: ctx.endpoint.kind.as_str().to_string(),
                                model: ctx.endpoint.model.clone(),
                                context_window: ctx.endpoint.capabilities.context_window,
                                route_label: route_label_from_state(),
                            };
                            let _ = ev_tx.send(WorkerEvent::OnboardSaved(Ok(info)));
                        }
                        Err(err) => {
                            let _ = ev_tx.send(WorkerEvent::OnboardSaved(Err(err)));
                        }
                    }
                }
                WorkerCmd::SwitchModel { provider, model } => {
                    let target = format!("{provider}/{model}");
                    apply_live_model_switch(&mut ctx, &ev_tx, &target, None);
                }
                WorkerCmd::ProbeAllEndpoints => {
                    spawn_probe_all_endpoints(ev_tx.clone());
                }
                WorkerCmd::RunDoctor => {
                    let ws = ctx.workspace.clone();
                    let ep = ctx.endpoint.clone();
                    let tx = ev_tx.clone();
                    std::thread::spawn(move || {
                        let ((code, full, _), llm_ok, latency_ms) =
                            crate::doctor_cmd::run_doctor_for_endpoint(&ws, Some(&ep));
                        let _ = tx.send(WorkerEvent::DoctorReport {
                            ok: code == 0,
                            llm_ok,
                            latency_ms,
                            endpoint_id: ep.id,
                            report: full,
                        });
                    });
                }
            }
        }
        rt_w.block_on(ctx.shutdown());
        let _ = done_tx.send(());
    });

    if enable_raw_mode().is_err() {
        let _ = cmd_tx.send(WorkerCmd::Quit);
        let _ = done_rx.recv_timeout(Duration::from_millis(1500));
        let _ = worker.join();
        return run_repl_sync(workspace, flags);
    }
    let mut stdout = io::stdout();
    if execute!(stdout, EnterAlternateScreen).is_err() {
        let _ = disable_raw_mode();
        let _ = cmd_tx.send(WorkerCmd::Quit);
        let _ = done_rx.recv_timeout(Duration::from_millis(1500));
        let _ = worker.join();
        return run_repl_sync(workspace, flags);
    }
    if state.mouse_capture_enabled {
        let _ = execute!(stdout, EnableBracketedPaste, EnableMouseCapture);
    } else {
        let _ = execute!(stdout, EnableBracketedPaste, DisableMouseCapture);
    }
    let mut last_mouse_capture = state.mouse_capture_enabled;
    let _ = execute!(
        stdout,
        crossterm::terminal::SetTitle(cockpit_render::format_terminal_title()),
        crossterm::cursor::SetCursorStyle::BlinkingBar
    );
    state.trigger_endpoint_probes(Some(&cmd_tx));
    let term_guard = TerminalGuard;
    let prev_hook = Arc::new(std::panic::take_hook());
    let prev_for_panic = Arc::clone(&prev_hook);
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let mut out = io::stdout();
        let _ = execute!(
            out,
            DisableMouseCapture,
            DisableBracketedPaste,
            LeaveAlternateScreen,
            crossterm::terminal::SetTitle(""),
            crossterm::cursor::SetCursorStyle::DefaultUserShape,
            crossterm::cursor::Show
        );
        prev_for_panic(info);
    }));

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = match Terminal::new(backend) {
        Ok(t) => t,
        Err(_) => {
            drop(term_guard);
            std::panic::set_hook(Box::new(move |info| prev_hook(info)));
            let _ = cmd_tx.send(WorkerCmd::Quit);
            if done_rx.recv_timeout(Duration::from_millis(1500)).is_ok() {
                let _ = worker.join();
            }
            return 1;
        }
    };

    let mut prev_modal_open =
        state.modal != super::state::OverlayModal::None || state.show_keybindings;
    while !state.should_quit {
        while let Ok(ev) = ev_rx.try_recv() {
            state.apply_worker_event(ev);
        }
        state.poll_session_discovery();
        state.dispatch_queued_if_ready(&cmd_tx, &abort_flag);
        if state.mouse_capture_enabled != last_mouse_capture {
            last_mouse_capture = state.mouse_capture_enabled;
            if last_mouse_capture {
                let _ = execute!(terminal.backend_mut(), EnableMouseCapture);
            } else {
                let _ = execute!(terminal.backend_mut(), DisableMouseCapture);
            }
        }
        let modal_open = state.modal != super::state::OverlayModal::None || state.show_keybindings;
        if modal_open && !prev_modal_open {
            state.modal_transition = super::animations::TransitionState::start();
        }
        prev_modal_open = modal_open;
        state.modal_transition.tick();
        state.toasts.tick();
        state.tick = state.tick.wrapping_add(1);
        if state.pending_external_editor {
            state.pending_external_editor = false;
            let _ = disable_raw_mode();
            let _ = execute!(
                terminal.backend_mut(),
                DisableMouseCapture,
                DisableBracketedPaste,
                LeaveAlternateScreen,
                crossterm::cursor::Show
            );
            let res = super::events::compose_in_external_editor(&state.input);
            let _ = enable_raw_mode();
            let _ = execute!(
                terminal.backend_mut(),
                EnterAlternateScreen,
                EnableBracketedPaste,
                crossterm::cursor::SetCursorStyle::BlinkingBar
            );
            if last_mouse_capture {
                let _ = execute!(terminal.backend_mut(), EnableMouseCapture);
            }
            let _ = terminal.clear();
            match res {
                Ok(edited) => {
                    let normalized = edited
                        .replace("\r\n", "\n")
                        .replace('\r', "\n")
                        .trim_end_matches('\n')
                        .to_string();
                    if normalized != state.input {
                        state.push_composer_undo_snapshot();
                        state.input = normalized;
                        state.cursor_pos = state.input.len();
                        state.input_scroll = 0;
                    }
                }
                Err(e) => {
                    state.toasts.push(
                        super::components::toast::ToastLevel::Warning,
                        e,
                        48,
                    );
                }
            }
        }
        if state.pending_terminal_clear {
            state.pending_terminal_clear = false;
            let _ = terminal.clear();
        }
        if let Some(cue) = state.pending_bell.take() {
            super::bell::play_async(cue);
        }
        let _ = terminal.draw(|f| draw_ui(f, &mut state));

        if event::poll(Duration::from_millis(60)).unwrap_or(false) {
            loop {
                match event::read() {
                    Ok(Event::Key(key)) => state.handle_key(key, &cmd_tx, &abort_flag),
                    Ok(Event::Paste(text)) => state.handle_paste(&text),
                    Ok(Event::Mouse(mouse)) => state.handle_mouse(mouse, &cmd_tx, &abort_flag),
                    Ok(_) => {}
                    Err(_) => break,
                }
                if state.should_quit || !event::poll(Duration::ZERO).unwrap_or(false) {
                    break;
                }
            }
        }
    }

    lifecycle.close();
    if let Some(pending) = state.pending_approval.take() {
        let _ = pending.reply.send(false);
    }
    if let Some(pq) = state.pending_question.take() {
        let _ = pq.reply.send(None);
    }
    drop(ev_rx);
    let _ = cmd_tx.send(WorkerCmd::Quit);
    drop(terminal);
    drop(term_guard);
    std::panic::set_hook(Box::new(move |info| prev_hook(info)));
    let killed = JobManager::global().kill_workspace(workspace);
    if killed > 0 {
        eprintln!("champ: terminated {killed} background job(s) on exit");
    }
    if done_rx.recv_timeout(Duration::from_millis(1500)).is_ok() {
        let _ = worker.join();
    }
    0
}

pub fn repl_prompt_approval(
    req: &ApprovalRequest,
    reader: &mut dyn BufRead,
    writer: &mut dyn Write,
) -> (bool, bool) {
    let _ = writeln!(
        writer,
        "\n[approval] tool={} reason={}",
        req.tool_name, req.policy_reason
    );
    if let Some(ref pv) = req.preview {
        if let Some(ref lbl) = pv.label {
            let _ = writeln!(writer, "  {lbl}");
        }
        if let Some(ref paths) = pv.target_paths {
            if !paths.is_empty() {
                let _ = writeln!(writer, "  target: {}", paths.join(", "));
            }
        }
    } else if !req.args_json.is_empty() {
        let _ = writeln!(writer, "  args: {}", req.args_json);
    }
    let _ = write!(writer, "Approve? [y]es / [a]lways (session) / [n]o: ");
    let _ = writer.flush();

    let mut resp = String::new();
    if reader.read_line(&mut resp).is_err() {
        return (false, false);
    }
    match resp.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => (true, false),
        "a" | "always" => (true, true),
        _ => (false, false),
    }
}

pub fn repl_prompt_ask_user(
    question: &str,
    options: &[String],
    reader: &mut dyn BufRead,
    writer: &mut dyn Write,
) -> Option<String> {
    let _ = writeln!(writer, "\n[question] {question}");
    if !options.is_empty() {
        let _ = writeln!(writer, "Options: {}", options.join(", "));
    }
    let _ = write!(writer, "Answer (empty to dismiss/default): ");
    let _ = writer.flush();

    let mut resp = String::new();
    match reader.read_line(&mut resp) {
        Ok(0) | Err(_) => None,
        Ok(_) => {
            let trimmed = resp.trim();
            if trimmed.is_empty() {
                options.first().cloned()
            } else {
                Some(trimmed.to_string())
            }
        }
    }
}

/// Interactive line REPL (`champ --repl`) for non-alt-screen or piped interactive use.
pub fn run_repl_sync(workspace: &Path, flags: &Flags) -> i32 {
    let rt = crate::runtime::shared_handle();
    let ep = match agent::resolve_flags_endpoint_in_workspace(workspace, flags) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("champ: {e}");
            return 1;
        }
    };
    let profile = match crate::policy_cmd::resolve_permission_profile_for_flags(flags) {
        Ok(profile) => profile,
        Err(error) => {
            eprintln!("champ: {error}");
            return 2;
        }
    };
    let mut ctx = rt.block_on(AgentRuntimeContext::new(
        workspace,
        ep,
        profile.read_only(),
        profile.auto_approve(),
    ));
    ctx.mode_lock_reason =
        crate::policy_cmd::permission_profile_lock_reason(flags, profile);
    if let Some(ref ssh_spec) = flags.ssh_workspace {
        if let Ok(mut target) = crate::remote_ssh::parse_ssh_workspace_spec(ssh_spec) {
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
    }
    for img_path in &flags.images {
        match crate::multimodal::load_image_attachment_in_workspace(workspace, img_path) {
            Ok(att) => ctx.pending_images.push(att),
            Err(e) => {
                eprintln!("champ: invalid --image '{img_path}': {e}");
                return 1;
            }
        }
    }
    if let Some(ref import_path) = flags.import_session {
        match crate::session::import_session_file(
            workspace,
            Path::new(import_path),
            flags.session.as_deref(),
        )
        .and_then(|sid| ctx.load_session(&sid))
        {
            Ok(n) => {
                println!("Imported requested session ({n} message(s) in context).");
            }
            Err(e) => {
                eprintln!(
                    "champ: failed to import session ({})",
                    session_load_failure_reason(&e)
                );
                return 1;
            }
        }
    } else if let Some(id) = flags.session.as_deref() {
        match ctx.load_session(id) {
            Ok(n) => {
                if n > 0 {
                    println!("Resumed requested session ({n} message(s) in context).");
                }
            }
            Err(e) => {
                eprintln!(
                    "champ: failed to load requested session ({})",
                    session_load_failure_reason(&e)
                );
                return 1;
            }
        }
    } else {
        ctx.session_id = Some(default_session_id());
    }

    let abort_flag = Arc::new(AtomicBool::new(false));
    let in_turn = Arc::new(AtomicBool::new(false));
    {
        let ab = Arc::clone(&abort_flag);
        let active = Arc::clone(&in_turn);
        rt.spawn(async move {
            while tokio::signal::ctrl_c().await.is_ok() {
                if active.load(Ordering::SeqCst) {
                    ab.store(true, Ordering::SeqCst);
                } else {
                    eprintln!("\n(Use /exit or /quit to exit REPL)");
                }
            }
        });
    }

    let session_allowed = Arc::new(Mutex::new(crate::allowlist::load_tools(workspace)));

    println!(
        "Champ REPL ({}/{}) — type /help or /exit",
        ctx.endpoint.kind.as_str(),
        ctx.endpoint.model
    );
    let max_iter = flags.max_iterations.unwrap_or(40);
    loop {
        print!("champ> ");
        let _ = io::stdout().flush();
        let mut line = String::new();
        match io::stdin().read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == "/exit" || trimmed == "/quit" {
            break;
        }
        if let Some(parsed_shell) = parse_bang_shell_command(trimmed) {
            match parsed_shell {
                Err(usage) => println!("{usage}"),
                Ok(shell_cmd) => {
                    abort_flag.store(false, Ordering::SeqCst);
                    in_turn.store(true, Ordering::SeqCst);
                    let allowed_for_approve = Arc::clone(&session_allowed);
                    let ab_for_approve = Arc::clone(&abort_flag);
                    let mut approve_fn = move |req: &ApprovalRequest| -> bool {
                        if ab_for_approve.load(Ordering::SeqCst) {
                            return false;
                        }
                        if req.allow_session_cache && !req.tool_name.is_empty() {
                            if let Ok(guard) = allowed_for_approve.lock() {
                                if guard.contains(&req.tool_name) {
                                    return true;
                                }
                            }
                        }
                        let stdin = io::stdin();
                        let mut reader = stdin.lock();
                        let mut stderr = io::stderr();
                        let (approved, allow_sess) =
                            repl_prompt_approval(req, &mut reader, &mut stderr);
                        if approved
                            && allow_sess
                            && req.allow_session_cache
                            && !req.tool_name.is_empty()
                        {
                            if let Ok(mut guard) = allowed_for_approve.lock() {
                                guard.insert(req.tool_name.clone());
                            }
                        }
                        approved
                    };
                    let res = rt.block_on(execute_local_bang_command(
                        &mut ctx,
                        shell_cmd,
                        false,
                        Some(&mut approve_fn),
                    ));
                    in_turn.store(false, Ordering::SeqCst);
                    match res {
                        Ok(out) => print!("{out}"),
                        Err(e) => eprintln!("error: {e}"),
                    }
                }
            }
            continue;
        }
        if trimmed.starts_with('/') {
            if trimmed.starts_with("/mode ") || trimmed == "/mode" {
                if let Ok(mut guard) = session_allowed.lock() {
                    *guard = crate::allowlist::load_tools(workspace);
                }
            }
            let msg = rt.block_on(handle_slash_command(&mut ctx, trimmed));
            println!("{msg}");
            continue;
        }

        abort_flag.store(false, Ordering::SeqCst);
        in_turn.store(true, Ordering::SeqCst);
        let allowed_for_approve = Arc::clone(&session_allowed);
        let ab_for_approve = Arc::clone(&abort_flag);
        let mut hooks = TurnHooks {
            on_ask_user: Some(Box::new(|question, options| {
                let stdin = io::stdin();
                let mut reader = stdin.lock();
                let mut stderr = io::stderr();
                repl_prompt_ask_user(question, options, &mut reader, &mut stderr)
            })),
            approve: Some(Box::new(move |req| {
                if ab_for_approve.load(Ordering::SeqCst) {
                    return false;
                }
                if req.allow_session_cache && !req.tool_name.is_empty() {
                    if let Ok(guard) = allowed_for_approve.lock() {
                        if guard.contains(&req.tool_name) {
                            return true;
                        }
                    }
                }
                let stdin = io::stdin();
                let mut reader = stdin.lock();
                let mut stderr = io::stderr();
                let (approved, allow_sess) = repl_prompt_approval(req, &mut reader, &mut stderr);
                if approved && allow_sess && req.allow_session_cache && !req.tool_name.is_empty() {
                    if let Ok(mut guard) = allowed_for_approve.lock() {
                        guard.insert(req.tool_name.clone());
                    }
                }
                approved
            })),
            abort: Some(Arc::clone(&abort_flag)),
            ..TurnHooks::default()
        };
        let mut jsonl = None;
        let sid = ctx.session_id.clone();
        let res = rt.block_on(agent::run_loop_with_ctx(
            &mut ctx,
            trimmed,
            sid.as_deref(),
            max_iter,
            false,
            &mut hooks,
            &mut jsonl,
            Some(true),
        ));
        in_turn.store(false, Ordering::SeqCst);

        if let Ok(guard) = session_allowed.lock() {
            for tool in guard.iter() {
                ctx.allow_tool_for_session(tool);
            }
        }

        match res {
            Ok((reply, status)) => {
                if status == "cancelled" {
                    println!("Turn cancelled.");
                } else {
                    let _ = crate::session_log::append_agent_turn(
                        workspace,
                        ctx.session_id.as_deref(),
                        &ctx.endpoint.model,
                        trimmed,
                        &reply,
                    );
                }
            }
            Err(e) => eprintln!("error: {e}"),
        }
    }
    rt.block_on(ctx.shutdown());
    0
}

/// Map raw session-load error text onto a static user-safe reason so raw session
/// identifiers or paths are never emitted to terminal or CI logs.
fn session_load_failure_reason(err: &str) -> &'static str {
    let lower = err.to_ascii_lowercase();
    if lower.contains("invalid session") {
        "invalid session identifier"
    } else if lower.contains("not found") || lower.contains("no such file") {
        "session file not found"
    } else if lower.contains("symlink") {
        "refused symlinked session file"
    } else if lower.contains("does not match") {
        "session file path mismatch"
    } else {
        "failed to read session state"
    }
}

#[cfg(test)]
mod runtime_consolidation_tests {
    use super::*;

    #[test]
    fn tui_worker_lifecycle_shuts_down_cleanly_on_single_shared_runtime() {
        let ws = std::env::temp_dir().join(format!(
            "champ-tui-single-rt-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();

        let rt = crate::runtime::shared_handle();
        let ep = crate::agent::llm::LlmEndpoint {
            id: "ep".into(),
            name: "Ollama".into(),
            kind: crate::agent::providers::ProviderKind::Ollama,
            base_url: "http://127.0.0.1:11434".into(),
            model: "llama3.2".into(),
            api_key: None,
            capabilities: crate::agent::providers::detect_capabilities(
                crate::agent::providers::ProviderKind::Ollama,
                "llama3.2",
                None,
            ),
        };
        let mut ctx = rt.block_on(AgentRuntimeContext::new(&ws, ep, true, false));
        let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCmd>();
        let (ev_tx, ev_rx) = mpsc::channel::<WorkerEvent>();
        let (done_tx, done_rx) = mpsc::channel::<()>();

        let rt_w = rt.clone();
        let worker_rt_id = rt_w.id();
        let worker = std::thread::spawn(move || {
            emit_integrations_sync(&ctx, &rt_w, &ev_tx);
            while let Ok(cmd) = cmd_rx.recv() {
                if matches!(cmd, WorkerCmd::Quit) {
                    break;
                }
            }
            rt_w.block_on(ctx.shutdown());
            let _ = done_tx.send(());
        });

        assert_eq!(rt.id(), worker_rt_id);
        assert_eq!(crate::runtime::shared_runtime_init_count(), 1);
        assert!(ev_rx.recv_timeout(Duration::from_secs(5)).is_ok());

        cmd_tx.send(WorkerCmd::Quit).unwrap();
        assert!(done_rx.recv_timeout(Duration::from_secs(5)).is_ok());
        worker.join().expect("TUI worker exited cleanly");
        assert_eq!(crate::runtime::shared_runtime_init_count(), 1);

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn wait_for_tui_reply_returns_immediately_on_abort_or_reply() {
        let abort = AtomicBool::new(false);
        let (tx, rx) = mpsc::channel::<bool>();
        tx.send(true).unwrap();
        assert!(wait_for_tui_reply(&rx, &abort, false));

        let (_tx2, rx2) = mpsc::channel::<bool>();
        abort.store(true, Ordering::SeqCst);
        assert!(!wait_for_tui_reply(&rx2, &abort, false));
    }

    #[test]
    fn session_load_failure_reason_omits_raw_session_identifier() {
        let reason = session_load_failure_reason("invalid session id: secret-sess-123");
        assert_eq!(reason, "invalid session identifier");
        assert!(!reason.contains("secret-sess-123"));
        assert_eq!(
            session_load_failure_reason("refusing symlinked session"),
            "refused symlinked session file"
        );
        assert_eq!(
            session_load_failure_reason("unexpected io failure"),
            "failed to read session state"
        );
    }
}
