//! TUI background worker, slash command handler, terminal event loop, and line REPL.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use crossterm::event::{self, DisableBracketedPaste, EnableBracketedPaste, Event};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use crate::agent::jobs::JobManager;
use crate::agent::llm::list_configured_models;
use crate::agent::tool_preview::ApprovalRequest;
use crate::agent::{self, AgentRuntimeContext, TurnHooks};
use crate::args::Flags;

use super::render::draw_ui;
use super::state::{
    format_lsp_details, format_lsp_summary, format_mcp_details, format_mcp_summary,
    route_label_from_state, TuiState, TuiTheme, WorkerCmd, WorkerEvent,
};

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
                format_mcp_details(&statuses).join("\n")
            }
        }
        "/lsp" => {
            let statuses = ctx.lsp.statuses().await;
            if statuses.is_empty() {
                "No LSP servers configured.".into()
            } else {
                format_lsp_details(&statuses).join("\n")
            }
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

fn emit_integrations_sync(
    ctx: &AgentRuntimeContext,
    rt: &tokio::runtime::Runtime,
    ev_tx: &mpsc::Sender<WorkerEvent>,
) {
    let mcp_statuses = ctx.mcp.statuses();
    let lsp_statuses = rt.block_on(ctx.lsp.statuses());
    let _ = ev_tx.send(WorkerEvent::IntegrationsSync {
        mcp_summary: format_mcp_summary(&mcp_statuses),
        lsp_summary: format_lsp_summary(&lsp_statuses),
        mcp_details: format_mcp_details(&mcp_statuses),
        lsp_details: format_lsp_details(&lsp_statuses),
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
            DisableBracketedPaste,
            LeaveAlternateScreen,
            crossterm::cursor::Show
        );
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

    let (done_tx, done_rx) = mpsc::channel::<()>();

    let worker = std::thread::spawn(move || {
        let rt_w = tokio::runtime::Runtime::new().expect("tokio-worker");
        emit_integrations_sync(&ctx, &rt_w, &ev_tx);
        while let Ok(cmd) = cmd_rx.recv() {
            match cmd {
                WorkerCmd::Quit => break,
                WorkerCmd::SyncIntegrations => {
                    emit_integrations_sync(&ctx, &rt_w, &ev_tx);
                }
                WorkerCmd::RunSetup => {
                    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("champ"));
                    let output = std::process::Command::new(exe)
                        .args(["setup", "--yes", "--ollama"])
                        .current_dir(&ctx.workspace)
                        .stdin(Stdio::null())
                        .output();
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
                    let info = rt_w.block_on(handle_slash_command(&mut ctx, &s));
                    let _ = ev_tx.send(WorkerEvent::Info(info));
                    let _ = ev_tx.send(WorkerEvent::SlashFinished {
                        provider: ctx.endpoint.kind.as_str().to_string(),
                        model: ctx.endpoint.model.clone(),
                        context_window: ctx.endpoint.capabilities.context_window,
                        tokens_est: ctx.token_calibration.estimate_messages_tokens(&ctx.messages),
                        mode_label: current_mode_label(&ctx),
                        route_label: route_label_from_state(),
                    });
                    emit_integrations_sync(&ctx, &rt_w, &ev_tx);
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
                            let is_cancelled = status == "cancelled";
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
                                tokens_est: ctx.token_calibration.estimate_messages_tokens(&ctx.messages),
                                mode_label: current_mode_label(&ctx),
                                route_label: route_label_from_state(),
                            });
                        }
                        Err(e) => {
                            let is_cancelled = e.eq_ignore_ascii_case("aborted");
                            let _ = ev_tx.send(WorkerEvent::TurnFinished {
                                ok: false,
                                cancelled: is_cancelled,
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
                    emit_integrations_sync(&ctx, &rt_w, &ev_tx);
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
    let _ = execute!(stdout, EnableBracketedPaste);
    let term_guard = TerminalGuard;
    let prev_hook = Arc::new(std::panic::take_hook());
    let prev_for_panic = Arc::clone(&prev_hook);
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let mut out = io::stdout();
        let _ = execute!(
            out,
            DisableBracketedPaste,
            LeaveAlternateScreen,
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

    while !state.should_quit {
        while let Ok(ev) = ev_rx.try_recv() {
            state.apply_worker_event(ev);
        }
        state.tick = state.tick.wrapping_add(1);
        let _ = terminal.draw(|f| draw_ui(f, &state));

        if event::poll(Duration::from_millis(60)).unwrap_or(false) {
            loop {
                match event::read() {
                    Ok(Event::Key(key)) => state.handle_key(key, &cmd_tx, &abort_flag),
                    Ok(Event::Paste(text)) => state.handle_paste(&text),
                    Ok(_) => {}
                    Err(_) => break,
                }
                if state.should_quit || !event::poll(Duration::ZERO).unwrap_or(false) {
                    break;
                }
            }
        }
    }

    abort_flag.store(true, Ordering::SeqCst);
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
        if trimmed.starts_with('/') {
            let msg = rt.block_on(handle_slash_command(&mut ctx, trimmed));
            println!("{msg}");
            continue;
        }

        abort_flag.store(false, Ordering::SeqCst);
        in_turn.store(true, Ordering::SeqCst);
        let allowed_for_approve = Arc::clone(&session_allowed);
        let mut hooks = TurnHooks {
            on_ask_user: Some(Box::new(|question, options| {
                let stdin = io::stdin();
                let mut reader = stdin.lock();
                let mut stderr = io::stderr();
                repl_prompt_ask_user(question, options, &mut reader, &mut stderr)
            })),
            approve: Some(Box::new(move |req| {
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
