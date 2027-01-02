use std::io::Read;
use std::path::PathBuf;

use champ_cli_rs::args::{parse_args, Mode, ParseResult};
use champ_cli_rs::session::sessions_report;
use champ_cli_rs::{format_version, USAGE};

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

fn main() {
    warn_if_deprecated_ts_cli_env();
    let _ = champ_cli_rs::config_migrations::run_startup_migrations();
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let cwd = std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .to_string_lossy()
        .to_string();
    let stdin_is_tty = atty_is_tty();

    match parse_args(&argv, stdin_is_tty, &cwd) {
        ParseResult::Help => {
            print!("{USAGE}");
            std::process::exit(EXIT_OK);
        }
        ParseResult::Version => {
            print!("{}", format_version());
            std::process::exit(EXIT_OK);
        }
        ParseResult::Sessions { cwd } => match sessions_report(&PathBuf::from(cwd)) {
            Ok(report) => {
                print!("{report}");
                std::process::exit(EXIT_OK);
            }
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(EXIT_FAILURE);
            }
        },
        ParseResult::SessionExport { cwd, id, redact } => {
            if !redact {
                eprintln!("error: sessions export requires --redact");
                std::process::exit(EXIT_USAGE);
            }
            match champ_cli_rs::session::export_session(&PathBuf::from(cwd), &id, true) {
                Ok(out) => {
                    print!("{out}");
                    std::process::exit(EXIT_OK);
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(EXIT_FAILURE);
                }
            }
        }
        ParseResult::SessionPrune { cwd } => {
            match champ_cli_rs::session::prune_empty_sessions(&PathBuf::from(cwd)) {
                Ok(out) => {
                    print!("{out}");
                    std::process::exit(EXIT_OK);
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(EXIT_FAILURE);
                }
            }
        }
        ParseResult::RoutingExplain => {
            let (code, out, err) = champ_cli_rs::routing_cmd::run_routing_explain();
            emit_and_exit(code, out, err);
        }
        ParseResult::Logs { tail, clear } => {
            let (code, out, err) = champ_cli_rs::diag_log::run_logs_command(tail, clear);
            emit_and_exit(code, out, err);
        }
        ParseResult::ListSkills { cwd, no_skills } => {
            let loaded =
                champ_cli_rs::skills::load_cli_skills(&PathBuf::from(&cwd), no_skills, None);
            for problem in &loaded.problems {
                eprintln!("[champ] skill ignored: {problem}");
            }
            println!(
                "{}",
                champ_cli_rs::skills::format_skill_list(&loaded.skills)
            );
            std::process::exit(EXIT_OK);
        }
        ParseResult::Config { cwd, command } => handle_config(&argv, &cwd, command),
        ParseResult::Memory {
            cwd,
            scope,
            command,
        } => {
            let (code, out, err) =
                champ_cli_rs::memory_bank::run_memory_cli(&PathBuf::from(&cwd), scope, command);
            emit_and_exit(code, out, err);
        }
        ParseResult::Policy { cwd, command } => {
            let (code, out, err) = match command {
                champ_cli_rs::args::PolicyCommand::Show => {
                    champ_cli_rs::policy_cmd::run_policy(&PathBuf::from(&cwd), false)
                }
                champ_cli_rs::args::PolicyCommand::Validate => {
                    champ_cli_rs::policy_cmd::run_policy(&PathBuf::from(&cwd), true)
                }
                champ_cli_rs::args::PolicyCommand::Test {
                    file,
                    headless,
                    json,
                } => champ_cli_rs::audit_bundle::run_policy_test_cli(
                    &PathBuf::from(&cwd),
                    &file,
                    headless,
                    json,
                ),
            };
            emit_and_exit(code, out, err);
        }
        ParseResult::Review { cwd, command } => {
            let (code, out, err) =
                champ_cli_rs::review_cmd::run_review(&PathBuf::from(&cwd), command);
            emit_and_exit(code, out, err);
        }
        ParseResult::Index { cwd } => handle_index(&argv, &cwd),
        ParseResult::Team { cwd, argv, yes } => {
            let ws = PathBuf::from(&cwd);
            let _ = champ_cli_rs::local_profile::ensure_local_defaults();
            let (code, out, err) = champ_cli_rs::runtime::block_on(
                champ_cli_rs::team_cmd::run_team_command(&ws, &argv, yes),
            );
            emit_and_exit(code, out, err);
        }
        ParseResult::Error(msg) => {
            eprintln!("error: {msg}");
            eprintln!();
            eprint!("{USAGE}");
            std::process::exit(EXIT_USAGE);
        }
        ParseResult::Update {
            cwd: update_cwd,
            check,
            dry_run,
            force,
            from_source,
            allow_unsigned,
            git_ref,
            repo,
            prefix,
        } => {
            let opts = champ_cli_rs::update_cmd::UpdateOptions {
                check,
                dry_run,
                force,
                from_source,
                allow_unsigned,
                git_ref,
                repo,
                prefix,
            };
            let (code, out, err) =
                champ_cli_rs::update_cmd::run_update_with_opts(&PathBuf::from(&update_cwd), &opts);
            // On success, print status diagnostics (installed/latest) before the
            // final result line so terminals don't show the old installed version
            // *after* "Updated champ X.Y.Z".
            if code == 0 {
                if !err.is_empty() {
                    eprint!("{err}");
                }
                if !out.is_empty() {
                    print!("{out}");
                }
                std::process::exit(code);
            }
            emit_and_exit(code, out, err);
        }
        ParseResult::NativeSubcommand { cwd } => handle_native_subcommand(&argv, &cwd),
        ParseResult::Run(mut f) => {
            let mut ws = PathBuf::from(&f.cwd);
            // Establish & authenticate SSH remote workspace BEFORE entering TUI raw mode
            // so OpenSSH can prompt for password, passphrase, 2FA, or host-key confirmation.
            let mut ssh_session: Option<champ_cli_rs::remote_ssh::SshWorkspaceSession> = None;
            if let Some(ref ssh_spec) = f.ssh_workspace.clone() {
                let target = match champ_cli_rs::remote_ssh::parse_ssh_workspace_spec(ssh_spec) {
                    Ok(t) => t,
                    Err(e) => {
                        eprintln!("champ: invalid SSH workspace '{ssh_spec}': {e}");
                        std::process::exit(EXIT_USAGE);
                    }
                };
                let interactive_auth =
                    stdin_is_tty && !f.non_interactive && !matches!(f.mode, Some(Mode::Rpc));
                match champ_cli_rs::remote_ssh::connect_ssh_workspace(
                    &target,
                    f.ssh_mount,
                    interactive_auth,
                ) {
                    Ok(sess) => {
                        if let Some(ref ctrl) = sess.target.control_path {
                            f.ssh_control_path = Some(ctrl.to_string_lossy().to_string());
                        }
                        if let Some(ref mount_dir) = sess.target.mount_point {
                            f.ssh_mount_point = Some(mount_dir.to_string_lossy().to_string());
                            ws = mount_dir.clone();
                        }
                        champ_cli_rs::remote_ssh::register_active_ssh_cleanup(Some(
                            sess.target.clone(),
                        ));
                        ssh_session = Some(sess);
                    }
                    Err(e) => {
                        eprintln!("champ: failed to connect to remote workspace {ssh_spec}:\n{e}");
                        std::process::exit(EXIT_FAILURE);
                    }
                }
            }
            let _ = champ_cli_rs::local_profile::ensure_local_defaults();
            let rt = champ_cli_rs::runtime::shared_runtime();
            #[cfg(unix)]
            if ssh_session.is_some() {
                rt.spawn(async {
                    use tokio::signal::unix::{signal, SignalKind};
                    let mut term = signal(SignalKind::terminate()).ok();
                    let mut hup = signal(SignalKind::hangup()).ok();
                    tokio::select! {
                        _ = async {
                            if let Some(ref mut s) = term {
                                s.recv().await;
                            } else {
                                std::future::pending::<()>().await;
                            }
                        } => {}
                        _ = async {
                            if let Some(ref mut s) = hup {
                                s.recv().await;
                            } else {
                                std::future::pending::<()>().await;
                            }
                        } => {}
                    }
                    champ_cli_rs::remote_ssh::cleanup_active_ssh_session();
                    std::process::exit(143);
                });
            }
            let exit_code = if matches!(f.mode, Some(Mode::Rpc)) {
                champ_cli_rs::rpc::run_rpc_sync(&ws, &f)
            } else if matches!(f.mode, Some(Mode::Tui | Mode::Repl)) {
                #[cfg(feature = "tui")]
                {
                    if champ_cli_rs::tui_app::rust_tui_enabled() {
                        rt.block_on(champ_cli_rs::tui_app::run_interactive(&ws, &f))
                    } else {
                        eprintln!(
                            "champ: native TUI unavailable (build with --features tui)."
                        );
                        EXIT_FAILURE
                    }
                }
                #[cfg(not(feature = "tui"))]
                {
                    eprintln!(
                        "champ: native TUI unavailable (build with --features tui)."
                    );
                    EXIT_FAILURE
                }
            } else {
                match resolve_task(&f, stdin_is_tty) {
                    Ok(task) => rt.block_on(champ_cli_rs::agent::run_from_flags(&ws, &f, &task)),
                    Err(err) => {
                        eprintln!("{}", err.user_message());
                        err.exit_code()
                    }
                }
            };
            if let Some(mut sess) = ssh_session {
                sess.close();
            }
            std::process::exit(exit_code);
        }
    }
}

fn handle_config(_argv: &[String], cwd: &str, command: champ_cli_rs::args::ConfigCommand) {
    use champ_cli_rs::args::ConfigCommand as A;
    use champ_cli_rs::config_cmd::ConfigCommand as C;
    let mapped = match command {
        A::Show => C::Show,
        A::Get { key } => C::Get { key },
        A::Set { key, value } => C::Set { key, value },
        A::Validate => C::Validate,
        A::Doctor => C::Doctor,
        A::Export => C::Export { redact: true },
        A::Migrate { dry_run } => C::Migrate { dry_run },
        A::ScrubSecrets { dry_run } => C::ScrubSecrets { dry_run },
        A::Routing { mode } => C::Routing { mode },
        A::Edit => C::Edit,
    };
    let (code, out, err) = champ_cli_rs::config_cmd::run_config(&PathBuf::from(cwd), mapped);
    emit_and_exit(code, out, err);
}

fn extract_flag_value(argv: &[String], name: &str) -> Option<String> {
    let mut i = 0;
    while i < argv.len() {
        let arg = &argv[i];
        if arg == name {
            return argv.get(i + 1).cloned();
        }
        if let Some(rest) = arg.strip_prefix(&format!("{name}=")) {
            return Some(rest.to_string());
        }
        i += 1;
    }
    None
}

fn handle_index(argv: &[String], cwd: &str) {
    let ws = PathBuf::from(cwd);
    if let Some(em) = extract_flag_value(argv, "--embedding-model") {
        if !em.trim().is_empty() {
            std::env::set_var("CHAMP_EMBEDDING_MODEL", em.trim());
        }
    }
    if let Some(ep_name) = extract_flag_value(argv, "--embedding-provider") {
        let trimmed = ep_name.trim();
        if trimmed.is_empty() {
            eprintln!("error: --embedding-provider cannot be empty");
            std::process::exit(EXIT_USAGE);
        }
        let known_provider = champ_cli_rs::provider_cmd::normalize_provider(trimmed).is_ok();
        let configured_ep = champ_cli_rs::config_cmd::read_providers_document()
            .ok()
            .and_then(|doc| doc.get("endpoints").and_then(|v| v.as_array()).cloned())
            .is_some_and(|eps| {
                eps.iter().any(|e| {
                    e.get("id").and_then(|v| v.as_str()) == Some(trimmed)
                        || e.get("name")
                            .and_then(|v| v.as_str())
                            .is_some_and(|n| n.eq_ignore_ascii_case(trimmed))
                })
            });
        if !known_provider && !configured_ep {
            eprintln!("error: unknown embedding provider \"{trimmed}\"");
            std::process::exit(EXIT_USAGE);
        }
        match champ_cli_rs::agent::providers::resolve_endpoint_with_workspace(
            Some(&ws),
            "embedding",
            Some(trimmed),
            None,
            None,
            None,
        ) {
            Ok(ep) => {
                std::env::set_var("CHAMP_BASE_URL", &ep.base_url);
                if let Some(ref key) = ep.api_key {
                    std::env::set_var("CHAMP_API_KEY", key);
                } else {
                    std::env::remove_var("CHAMP_API_KEY");
                }
                let model_unset = std::env::var("CHAMP_EMBEDDING_MODEL")
                    .ok()
                    .is_none_or(|v| v.trim().is_empty());
                if model_unset && !ep.model.trim().is_empty() {
                    std::env::set_var("CHAMP_EMBEDDING_MODEL", ep.model.trim());
                }
            }
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(EXIT_FAILURE);
            }
        }
    }
    if argv.iter().any(|a| a == "--clear") {
        match champ_cli_rs::index_cmd::run_index_clear(&ws) {
            Ok(out) => {
                print!("{out}");
                std::process::exit(EXIT_OK);
            }
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(EXIT_FAILURE);
            }
        }
    }
    if argv.iter().any(|a| a == "--rebuild") {
        match champ_cli_rs::runtime::shared_runtime()
            .block_on(champ_cli_rs::index_cmd::run_index_rebuild(&ws))
        {
            Ok(out) => {
                print!("{out}");
                std::process::exit(EXIT_OK);
            }
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(EXIT_FAILURE);
            }
        }
    }
    if argv.iter().any(|a| a == "--watch") {
        match champ_cli_rs::runtime::shared_runtime()
            .block_on(champ_cli_rs::index_cmd::run_index_watch(&ws, None))
        {
            Ok(out) => {
                print!("{out}");
                std::process::exit(EXIT_OK);
            }
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(EXIT_FAILURE);
            }
        }
    }
    if argv.get(1).is_some_and(|s| s == "search") {
        let explain = argv.iter().any(|a| a == "--explain");
        let query: Vec<&str> = argv
            .iter()
            .skip(2)
            .filter(|a| !a.starts_with('-'))
            .map(|s| s.as_str())
            .collect();
        let q = query.join(" ");
        match champ_cli_rs::runtime::block_on(
            champ_cli_rs::index_search::codebase_search_with_explain(&ws, &q, 8, explain),
        ) {
            Ok(out) => {
                print!("{out}");
                std::process::exit(EXIT_OK);
            }
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(EXIT_FAILURE);
            }
        }
    }
    match champ_cli_rs::index_cmd::run_index_status(&ws) {
        Ok(out) => {
            print!("{out}");
            std::process::exit(EXIT_OK);
        }
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(EXIT_FAILURE);
        }
    }
}

fn handle_native_subcommand(argv: &[String], cwd: &str) {
    let ws = PathBuf::from(cwd);
    match argv.first().map(|s| s.as_str()) {
        Some("setup") => {
            let (code, out, err) = champ_cli_rs::setup_cmd::run_setup_with_args(argv);
            emit_and_exit(code, out, err);
        }
        Some("doctor") => {
            let (code, out, err) = champ_cli_rs::doctor_cmd::run_doctor_with_args(&ws, argv);
            emit_and_exit(code, out, err);
        }
        Some("provider") => {
            let (code, out, err) = champ_cli_rs::provider_cmd::run_provider(argv);
            emit_and_exit(code, out, err);
        }
        Some("board") => {
            let (code, out, err) = champ_cli_rs::board_cmd::run_board(&ws, argv);
            emit_and_exit(code, out, err);
        }
        Some("mcp") => {
            let (code, out, err) = champ_cli_rs::mcp_client::run_mcp_cli(&ws, argv);
            emit_and_exit(code, out, err);
        }
        Some("lsp") => {
            let (code, out, err) = champ_cli_rs::lsp_manager::run_lsp_cli(&ws, argv);
            emit_and_exit(code, out, err);
        }
        Some("plugin") => {
            let (code, out, err) = champ_cli_rs::plugins::run_plugin_cli(&ws, argv);
            emit_and_exit(code, out, err);
        }
        Some("audit") => {
            let (code, out, err) = champ_cli_rs::audit_bundle::run_audit_cli(&ws, argv);
            emit_and_exit(code, out, err);
        }
        Some("session-db") => {
            let (code, out, err) = champ_cli_rs::storage::run_session_store_cli(&ws, argv);
            emit_and_exit(code, out, err);
        }
        Some("server") => {
            let defaults = champ_cli_rs::args::Flags {
                cwd: cwd.to_string(),
                ..Default::default()
            };
            let code = champ_cli_rs::server::run_server_cli(&ws, &defaults, argv);
            std::process::exit(code);
        }
        Some("connect") => {
            let code = champ_cli_rs::server::run_connect_cli(argv);
            std::process::exit(code);
        }
        Some("models") => {
            let (code, out, err) = champ_cli_rs::provider_cmd::run_models(argv);
            emit_and_exit(code, out, err);
        }
        Some("model") => {
            let (code, out, err) = champ_cli_rs::provider_cmd::run_model(&ws, argv);
            emit_and_exit(code, out, err);
        }
        Some("browser") => {
            let (code, out, err) = handle_browser(argv);
            emit_and_exit(code, out, err);
        }
        _ => {
            eprintln!(
                "champ: unknown command (native Rust CLI).\n\
                 Legacy TypeScript / Ink: install `champ-ts` (`CHAMP_INSTALL_TS=1` with install.sh) and run `champ-ts` directly.\n\
                 Native: setup, doctor, provider, models, model, update, browser, team, board, index, config, policy, review, mcp, lsp, plugin, server, connect, sessions, RPC, TUI, agent.\n"
            );
            std::process::exit(1);
        }
    }
}

fn handle_browser(argv: &[String]) -> (i32, String, String) {
    let sub = argv.get(1).map(|s| s.as_str()).unwrap_or("");
    match sub {
        "install" => (
            0,
            "Champ does not bundle browsers or download runtime binaries.\n\
             Configure a W3C WebDriver server and set CHAMP_WEBDRIVER_URL (or CHAMP_REMOTE_BROWSER_URL),\n\
             or use `champ-ts` with Playwright (`corepack pnpm add -D playwright`).\n"
                .into(),
            String::new(),
        ),
        "check" => {
            let url = std::env::var("CHAMP_WEBDRIVER_URL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    std::env::var("CHAMP_REMOTE_BROWSER_URL")
                        .ok()
                        .filter(|s| !s.trim().is_empty())
                });
            let Some(base) = url else {
                return (
                    1,
                    String::new(),
                    "champ: browser check: no CHAMP_WEBDRIVER_URL or CHAMP_REMOTE_BROWSER_URL configured (use `champ-ts` for the Playwright adapter).\n".into(),
                );
            };
            let status_url = format!("{}/status", base.trim_end_matches('/'));
            let ok = champ_cli_rs::tls::apply_tls_and_proxy_blocking(
                reqwest::blocking::Client::builder().timeout(std::time::Duration::from_secs(3)),
            )
            .ok()
            .and_then(|b| b.build().ok())
            .and_then(|c| c.get(&status_url).send().ok())
            .is_some_and(|r| r.status().is_success());
            if ok {
                (0, format!("OK browser endpoint reachable: {base}\n"), String::new())
            } else {
                (
                    1,
                    String::new(),
                    format!("champ: browser endpoint unreachable at {status_url}\n"),
                )
            }
        }
        other => (
            2,
            String::new(),
            format!("champ: unknown browser subcommand \"{other}\" (expected: check, install)\n"),
        ),
    }
}

fn resolve_task(
    flags: &champ_cli_rs::args::Flags,
    stdin_is_tty: bool,
) -> champ_cli_rs::error::ChampResult<String> {
    use champ_cli_rs::error::ChampError;
    if let Some(skill) = &flags.skill {
        return Ok(format!("Use skill: {skill}"));
    }
    if let Some(t) = &flags.task {
        if !t.is_empty() {
            return Ok(t.clone());
        }
    }
    match flags.mode.as_ref() {
        Some(Mode::Stdin) | None if !stdin_is_tty => {
            let mut buf = String::new();
            std::io::stdin()
                .read_to_string(&mut buf)
                .map_err(|e| ChampError::io("failed reading task from stdin", e))?;
            let t = buf.trim().to_string();
            if t.is_empty() {
                return Err(ChampError::validation("stdin", "empty stdin task"));
            }
            Ok(t)
        }
        Some(Mode::Tui) | Some(Mode::Repl) | Some(Mode::Rpc) => Err(ChampError::validation(
            "mode",
            "native binary: TUI/REPL/RPC not built yet — pass a quoted task or pipe stdin",
        )),
        _ => Err(ChampError::validation(
            "task",
            "missing task — pass a prompt or use `champ -` with piped stdin",
        )),
    }
}

fn warn_if_deprecated_ts_cli_env() {
    let deprecated = std::env::var("CHAMP_USE_TS_CLI").ok().is_some_and(|v| {
        v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes")
    });
    if deprecated {
        eprintln!(
            "champ: CHAMP_USE_TS_CLI is no longer supported on the native binary; run `champ-ts` for the legacy TypeScript CLI.\n"
        );
    }
}

fn emit_and_exit(code: i32, out: String, err: String) {
    if !out.is_empty() {
        print!("{out}");
    }
    if !err.is_empty() {
        eprint!("{err}");
    }
    std::process::exit(code);
}

fn atty_is_tty() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
}
