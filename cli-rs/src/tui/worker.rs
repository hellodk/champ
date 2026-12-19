//! TUI background worker, slash command handler, terminal event loop, and line REPL.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use crossterm::event::{self, Event};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use crate::agent::jobs::JobManager;
use crate::agent::llm::list_configured_models;
use crate::agent::{self, AgentRuntimeContext, TurnHooks};
use crate::args::Flags;

use super::render::draw_ui;
use super::state::{route_label_from_state, TuiState, TuiTheme, WorkerCmd, WorkerEvent};

async fn handle_slash_command(ctx: &mut AgentRuntimeContext, raw: &str) -> String {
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
            let (_, out, _) =
                crate::plugins::run_plugin_cli(&ctx.workspace, &["plugin".into(), "list".into()]);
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
                        tokens_est: ctx.token_calibration.estimate_messages_tokens(&ctx.messages),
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
                                loop {
                                    if ab.load(Ordering::SeqCst) {
                                        return None;
                                    }
                                    match rrx.recv_timeout(Duration::from_millis(100)) {
                                        Ok(ans) => return ans,
                                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                                        Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                                    }
                                }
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
                                loop {
                                    if ab.load(Ordering::SeqCst) {
                                        return false;
                                    }
                                    match rrx.recv_timeout(Duration::from_millis(100)) {
                                        Ok(ok) => return ok,
                                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                                        Err(mpsc::RecvTimeoutError::Disconnected) => return false,
                                    }
                                }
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
                                tokens_est: ctx.token_calibration.estimate_messages_tokens(&ctx.messages),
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
                                tokens_est: ctx.token_calibration.estimate_messages_tokens(&ctx.messages),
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
    if let Some(pending) = state.pending_approval.take() {
        let _ = pending.reply.send(false);
    }
    if let Some((_, _, reply)) = state.pending_question.take() {
        let _ = reply.send(None);
    }
    drop(ev_rx);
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
