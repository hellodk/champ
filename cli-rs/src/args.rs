#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Oneshot,
    Tui,
    Repl,
    Stdin,
    Rpc,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Flags {
    pub help: bool,
    pub version: bool,
    pub yes: bool,
    pub commit: bool,
    pub json: bool,
    pub tui: bool,
    pub repl: bool,
    pub rpc: bool,
    pub list_sessions: bool,
    pub list_skills: bool,
    pub no_skills: bool,
    pub details: bool,
    pub allow_cloud: bool,
    pub workspace: bool,
    pub global: bool,
    pub dry_run: bool,
    pub redact: bool,
    pub inference: bool,
    pub check: bool,
    pub force: bool,
    pub headless: bool,
    pub ollama: bool,
    pub non_interactive: bool,
    pub interactive: bool,
    pub from_source: bool,
    pub allow_unsigned: bool,
    pub index_status: bool,
    pub index_rebuild: bool,
    pub index_clear: bool,
    pub index_watch: bool,
    pub cwd: String,
    pub ssh_workspace: Option<String>,
    pub ssh_mount: bool,
    pub ssh_control_path: Option<String>,
    pub ssh_mount_point: Option<String>,
    pub session: Option<String>,
    pub import_session: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub max_iterations: Option<u32>,
    pub permission_profile: Option<String>,
    pub theme: Option<String>,
    pub skill: Option<String>,
    pub file: Option<String>,
    pub hunk: Option<usize>,
    pub images: Vec<String>,
    pub endpoint: Option<String>,
    pub preference: Option<String>,
    pub max_attempts: Option<u32>,
    pub git_ref: Option<String>,
    pub repo: Option<String>,
    pub prefix: Option<String>,
    pub embedding_model: Option<String>,
    pub embedding_provider: Option<String>,
    pub task: Option<String>,
    pub mode: Option<Mode>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyCommand {
    Show,
    Validate,
    Test {
        file: String,
        headless: bool,
        json: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigCommand {
    Show,
    Get { key: String },
    Set { key: String, value: String },
    Validate,
    Doctor,
    Export,
    Migrate { dry_run: bool },
    ScrubSecrets { dry_run: bool },
    Routing { mode: String },
    Edit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewCommand {
    List {
        id: Option<String>,
    },
    Show {
        id: String,
    },
    Diff {
        id: String,
        file: Option<String>,
    },
    Accept {
        id: String,
        force: bool,
        file: Option<String>,
        hunk: Option<usize>,
    },
    Reject {
        id: String,
        force: bool,
        file: Option<String>,
        hunk: Option<usize>,
    },
    Dismiss {
        id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseResult {
    Help,
    Version,
    Sessions {
        cwd: String,
    },
    SessionExport {
        cwd: String,
        id: String,
        redact: bool,
    },
    SessionPrune {
        cwd: String,
    },
    RoutingExplain,
    Logs {
        tail: usize,
        clear: bool,
    },
    ListSkills {
        cwd: String,
        no_skills: bool,
    },
    Policy {
        cwd: String,
        command: PolicyCommand,
    },
    Config {
        cwd: String,
        command: ConfigCommand,
    },
    Memory {
        cwd: String,
        scope: Option<crate::memory_bank::MemoryScope>,
        command: crate::memory_bank::MemoryCommand,
    },
    Review {
        cwd: String,
        command: ReviewCommand,
    },
    /// `champ index` / `champ index --status` (read-only; mutating flags stay on TS).
    Index {
        cwd: String,
    },
    Team {
        cwd: String,
        argv: Vec<String>,
        yes: bool,
    },
    Run(Box<Flags>),
    Update {
        cwd: String,
        check: bool,
        dry_run: bool,
        force: bool,
        from_source: bool,
        allow_unsigned: bool,
        git_ref: Option<String>,
        repo: Option<String>,
        prefix: Option<String>,
    },
    /// Native parser handled flags; dispatch to the native Rust subcommand handler.
    NativeSubcommand {
        cwd: String,
    },
    Error(String),
}

fn flag_default(cwd: &str) -> Flags {
    Flags {
        cwd: cwd.to_string(),
        ..Flags::default()
    }
}

const TOP_LEVEL_COMMANDS: &[&str] = &[
    "index", "doctor", "team", "board", "update", "browser", "provider", "models", "model",
    "config", "memory", "policy", "review", "setup", "mcp", "lsp", "plugin", "server", "connect",
    "sessions", "routing", "logs",
];

fn take_value(
    argv: &[String],
    i: &mut usize,
    name: &str,
    inline: Option<String>,
) -> Result<String, String> {
    if let Some(v) = inline {
        return Ok(v);
    }
    let next = argv.get(*i + 1).cloned();
    match next {
        None => Err(format!("Missing value for {name}")),
        Some(v) if v.starts_with("--") || (v.starts_with('-') && v != "-") => {
            Err(format!("Missing value for {name}: \"{v}\" looks like another flag (use {name}=<value> if intended)"))
        }
        Some(v) => {
            *i += 1;
            Ok(v)
        }
    }
}

fn is_known_command(s: &str) -> bool {
    TOP_LEVEL_COMMANDS.contains(&s)
}

fn parse_config_command(positionals: &[String], flags: &Flags) -> ParseResult {
    let sub = positionals.get(1).map(|s| s.as_str());
    match sub {
        Some("show") if positionals.len() <= 2 => ParseResult::Config {
            cwd: flags.cwd.clone(),
            command: ConfigCommand::Show,
        },
        Some("get") => {
            let Some(key) = positionals.get(2) else {
                return ParseResult::Error("expected \"config get <key>\"".to_string());
            };
            if positionals.len() != 3 {
                return ParseResult::Error("expected \"config get <key>\"".to_string());
            }
            ParseResult::Config {
                cwd: flags.cwd.clone(),
                command: ConfigCommand::Get { key: key.clone() },
            }
        }
        Some("set") => {
            let key = positionals.get(2);
            let value = positionals.get(3);
            if key.is_none() || value.is_none() {
                return ParseResult::Error("expected \"config set <key> <value>\"".to_string());
            }
            if positionals.len() != 4 {
                return ParseResult::Error("expected \"config set <key> <value>\"".to_string());
            }
            ParseResult::Config {
                cwd: flags.cwd.clone(),
                command: ConfigCommand::Set {
                    key: key.unwrap().clone(),
                    value: value.unwrap().clone(),
                },
            }
        }
        Some("edit") => {
            if positionals.len() != 2 {
                return ParseResult::Error("unexpected arguments for \"config edit\"".to_string());
            }
            ParseResult::Config {
                cwd: flags.cwd.clone(),
                command: ConfigCommand::Edit,
            }
        }
        Some("validate") if positionals.len() <= 2 => ParseResult::Config {
            cwd: flags.cwd.clone(),
            command: ConfigCommand::Validate,
        },
        Some("doctor") if positionals.len() <= 2 => ParseResult::Config {
            cwd: flags.cwd.clone(),
            command: ConfigCommand::Doctor,
        },
        Some("export") => {
            if !flags.redact {
                return ParseResult::Error("config export requires --redact".to_string());
            }
            if positionals.len() != 2 {
                return ParseResult::Error(
                    "unexpected arguments for \"config export\"".to_string(),
                );
            }
            ParseResult::Config {
                cwd: flags.cwd.clone(),
                command: ConfigCommand::Export,
            }
        }
        Some("migrate") if positionals.len() <= 2 => ParseResult::Config {
            cwd: flags.cwd.clone(),
            command: ConfigCommand::Migrate {
                dry_run: flags.dry_run,
            },
        },
        Some("scrub-secrets") if positionals.len() <= 2 => ParseResult::Config {
            cwd: flags.cwd.clone(),
            command: ConfigCommand::ScrubSecrets {
                dry_run: flags.dry_run,
            },
        },
        Some("routing") => {
            let mode = positionals.get(2).map(|s| s.as_str());
            if mode != Some("auto") && mode != Some("manual") {
                return ParseResult::Error(
                    "expected \"auto\" or \"manual\" for \"config routing\"".to_string(),
                );
            }
            if positionals.len() != 3 {
                return ParseResult::Error(
                    "expected \"auto\" or \"manual\" for \"config routing\"".to_string(),
                );
            }
            ParseResult::Config {
                cwd: flags.cwd.clone(),
                command: ConfigCommand::Routing {
                    mode: mode.unwrap().to_string(),
                },
            }
        }
        Some(other) => ParseResult::Error(format!("unknown config subcommand \"{other}\"")),
        None => ParseResult::Error("unknown config subcommand \"\"".to_string()),
    }
}

fn parse_command(head: &str, positionals: &[String], flags: &Flags) -> ParseResult {
    match head {
        "config" => parse_config_command(positionals, flags),
        "memory" => {
            if flags.tui || flags.repl || flags.rpc {
                return ParseResult::Error(
                    "cannot combine memory with --tui, --repl, or --rpc".to_string(),
                );
            }
            if flags.global && flags.workspace {
                return ParseResult::Error(
                    "cannot combine --global and --workspace on `champ memory`".to_string(),
                );
            }
            let scope = if flags.global {
                Some(crate::memory_bank::MemoryScope::Global)
            } else if flags.workspace {
                Some(crate::memory_bank::MemoryScope::Workspace)
            } else {
                None
            };
            let sub = positionals.get(1).map(|s| s.as_str()).unwrap_or("list");
            match sub {
                "list" if positionals.len() <= 2 => ParseResult::Memory {
                    cwd: flags.cwd.clone(),
                    scope,
                    command: crate::memory_bank::MemoryCommand::List,
                },
                "show" | "read" | "get" => {
                    let Some(slug) = positionals.get(2) else {
                        return ParseResult::Error("expected \"memory show <slug>\"".to_string());
                    };
                    if positionals.len() != 3 {
                        return ParseResult::Error("expected \"memory show <slug>\"".to_string());
                    }
                    ParseResult::Memory {
                        cwd: flags.cwd.clone(),
                        scope,
                        command: crate::memory_bank::MemoryCommand::Show { slug: slug.clone() },
                    }
                }
                "save" | "set" => {
                    let Some(slug) = positionals.get(2) else {
                        return ParseResult::Error(
                            "expected \"memory save <slug> <content>\"".to_string(),
                        );
                    };
                    if positionals.len() < 4 {
                        return ParseResult::Error(
                            "expected \"memory save <slug> <content>\"".to_string(),
                        );
                    }
                    let content = positionals[3..].join(" ");
                    ParseResult::Memory {
                        cwd: flags.cwd.clone(),
                        scope,
                        command: crate::memory_bank::MemoryCommand::Save {
                            slug: slug.clone(),
                            content,
                        },
                    }
                }
                "rm" | "remove" | "delete" => {
                    let Some(slug) = positionals.get(2) else {
                        return ParseResult::Error("expected \"memory rm <slug>\"".to_string());
                    };
                    if positionals.len() != 3 {
                        return ParseResult::Error("expected \"memory rm <slug>\"".to_string());
                    }
                    ParseResult::Memory {
                        cwd: flags.cwd.clone(),
                        scope,
                        command: crate::memory_bank::MemoryCommand::Remove { slug: slug.clone() },
                    }
                }
                other => ParseResult::Error(format!(
                    "unknown memory subcommand \"{other}\" (expected: list, show, save, rm)"
                )),
            }
        }
        "policy" => {
            let sub = positionals.get(1).map(|s| s.as_str());
            match sub {
                Some("show") if positionals.len() == 2 => ParseResult::Policy {
                    cwd: flags.cwd.clone(),
                    command: PolicyCommand::Show,
                },
                Some("validate") if positionals.len() == 2 => ParseResult::Policy {
                    cwd: flags.cwd.clone(),
                    command: PolicyCommand::Validate,
                },
                Some("test") => {
                    if positionals.len() != 3 {
                        return ParseResult::Error(
                            "\"policy test\" requires a single <cases.json> file path".to_string(),
                        );
                    }
                    ParseResult::Policy {
                        cwd: flags.cwd.clone(),
                        command: PolicyCommand::Test {
                            file: positionals[2].clone(),
                            headless: flags.headless,
                            json: flags.json,
                        },
                    }
                }
                Some("show") | Some("validate") => ParseResult::Error(format!(
                    "unexpected arguments for \"policy\": {}",
                    positionals[2..].join(" ")
                )),
                Some(other) => ParseResult::Error(format!(
                    "unknown policy subcommand \"{other}\" (expected: show, validate, test)"
                )),
                None => ParseResult::Error(
                    "unknown policy subcommand \"\" (expected: show, validate, test)".to_string(),
                ),
            }
        }
        "index" => {
            if positionals.get(1).is_some_and(|s| s == "search") {
                let has_query = positionals.iter().skip(2).any(|a| a != "--explain");
                if !has_query {
                    return ParseResult::Error(
                        "\"index search\" requires a query string".to_string(),
                    );
                }
            } else {
                for extra in positionals.iter().skip(1) {
                    match extra.as_str() {
                        "--status" | "--rebuild" | "--clear" | "--watch" => {}
                        other => {
                            return ParseResult::Error(format!(
                                "unknown index flag \"{other}\" (expected: --status, --rebuild, --clear, --watch, or search)"
                            ));
                        }
                    }
                }
            }
            ParseResult::Index {
                cwd: flags.cwd.clone(),
            }
        }
        "team" => {
            if flags.repl || flags.tui {
                return ParseResult::Error("cannot combine team with --tui or --repl".to_string());
            }
            let non_flag: Vec<&String> =
                positionals.iter().filter(|a| !a.starts_with('-')).collect();
            let sub = non_flag.get(1).map(|s| s.as_str());
            match sub {
                Some("list") | Some("history") => {
                    if non_flag.len() > 2 {
                        return ParseResult::Error(format!(
                            "unexpected arguments for \"team {}\"",
                            sub.unwrap()
                        ));
                    }
                }
                Some("run") => {
                    if non_flag.len() < 4 {
                        return ParseResult::Error(
                            "\"team run\" requires a team name and a task description".to_string(),
                        );
                    }
                }
                Some("resume") => {
                    if non_flag.len() != 3 {
                        return ParseResult::Error("\"team resume\" requires a run id".to_string());
                    }
                }
                Some(other) => {
                    return ParseResult::Error(format!(
                        "unknown team subcommand \"{other}\" (expected: list, run, history, resume)"
                    ));
                }
                None => {
                    return ParseResult::Error(
                        "unknown team subcommand \"\" (expected: list, run, history, resume)"
                            .to_string(),
                    );
                }
            }
            ParseResult::Team {
                cwd: flags.cwd.clone(),
                argv: positionals.to_vec(),
                yes: flags.yes,
            }
        }
        "sessions" => {
            let sub = positionals.get(1).map(|s| s.as_str());
            match sub {
                None if positionals.len() == 1 => ParseResult::Sessions {
                    cwd: flags.cwd.clone(),
                },
                Some("export") => {
                    let Some(id) = positionals.get(2) else {
                        return ParseResult::Error(
                            "\"sessions export\" requires a session id".to_string(),
                        );
                    };
                    if positionals.len() > 3 {
                        return ParseResult::Error(format!(
                            "unexpected arguments for \"sessions export\": {}",
                            positionals[3..].join(" ")
                        ));
                    }
                    ParseResult::SessionExport {
                        cwd: flags.cwd.clone(),
                        id: id.clone(),
                        redact: flags.redact,
                    }
                }
                Some("prune") => {
                    if positionals.len() > 2 {
                        return ParseResult::Error(format!(
                            "unexpected arguments for \"sessions prune\": {}",
                            positionals[2..].join(" ")
                        ));
                    }
                    ParseResult::SessionPrune {
                        cwd: flags.cwd.clone(),
                    }
                }
                Some(other) => ParseResult::Error(format!(
                    "unknown sessions subcommand \"{other}\" (expected: export, prune)"
                )),
                None => ParseResult::Error(
                    "expected \"sessions export <id>\" or \"sessions prune\"".to_string(),
                ),
            }
        }
        "logs" => {
            let mut tail = crate::diag_log::DEFAULT_TAIL_LINES;
            let mut clear = false;
            let mut i = 1;
            while i < positionals.len() {
                match positionals[i].as_str() {
                    "--clear" => {
                        clear = true;
                        i += 1;
                    }
                    "--tail" => {
                        let Some(val) = positionals.get(i + 1) else {
                            return ParseResult::Error("missing value for \"--tail\"".to_string());
                        };
                        match val.parse::<usize>() {
                            Ok(n) => tail = n,
                            Err(_) => {
                                return ParseResult::Error(format!(
                                    "invalid --tail value \"{val}\" (expected positive integer)"
                                ));
                            }
                        }
                        i += 2;
                    }
                    other if other.starts_with("--tail=") => {
                        let val = &other["--tail=".len()..];
                        match val.parse::<usize>() {
                            Ok(n) => tail = n,
                            Err(_) => {
                                return ParseResult::Error(format!(
                                    "invalid --tail value \"{val}\" (expected positive integer)"
                                ));
                            }
                        }
                        i += 1;
                    }
                    other => {
                        return ParseResult::Error(format!(
                            "unknown argument for \"logs\": {other} (expected --tail <N> or --clear)"
                        ));
                    }
                }
            }
            ParseResult::Logs { tail, clear }
        }
        "routing" => {
            let sub = positionals.get(1).map(|s| s.as_str());
            match sub {
                Some("explain") => {
                    if positionals.len() > 2 {
                        return ParseResult::Error(format!(
                            "unexpected arguments for \"routing explain\": {}",
                            positionals[2..].join(" ")
                        ));
                    }
                    ParseResult::RoutingExplain
                }
                Some(other) => ParseResult::Error(format!(
                    "unknown routing subcommand \"{other}\" (expected: explain)"
                )),
                None => ParseResult::Error(
                    "unknown routing subcommand \"\" (expected: explain)".to_string(),
                ),
            }
        }
        "review" => {
            let sub = positionals.get(1).map(|s| s.as_str());
            let id = positionals.get(2).cloned();
            if flags.hunk.is_some() && !matches!(sub, Some("accept" | "reject")) {
                return ParseResult::Error(
                    "--hunk is only valid with `champ review accept` or `champ review reject`"
                        .to_string(),
                );
            }
            match sub {
                Some("list") if positionals.len() <= 3 => ParseResult::Review {
                    cwd: flags.cwd.clone(),
                    command: ReviewCommand::List { id },
                },
                Some("show") => {
                    let Some(id) = id else {
                        return ParseResult::Error("expected \"review show <id>\"".to_string());
                    };
                    if positionals.len() != 3 {
                        return ParseResult::Error("expected \"review show <id>\"".to_string());
                    }
                    ParseResult::Review {
                        cwd: flags.cwd.clone(),
                        command: ReviewCommand::Show { id },
                    }
                }
                Some("diff") => {
                    let Some(id) = id else {
                        return ParseResult::Error("expected \"review diff <id>\"".to_string());
                    };
                    if positionals.len() != 3 {
                        return ParseResult::Error("expected \"review diff <id>\"".to_string());
                    }
                    ParseResult::Review {
                        cwd: flags.cwd.clone(),
                        command: ReviewCommand::Diff {
                            id,
                            file: flags.file.clone(),
                        },
                    }
                }
                Some("accept") => {
                    let Some(id) = id else {
                        return ParseResult::Error("expected \"review accept <id>\"".to_string());
                    };
                    if positionals.len() != 3 {
                        return ParseResult::Error("expected \"review accept <id>\"".to_string());
                    }
                    ParseResult::Review {
                        cwd: flags.cwd.clone(),
                        command: ReviewCommand::Accept {
                            id,
                            force: flags.force,
                            file: flags.file.clone(),
                            hunk: flags.hunk,
                        },
                    }
                }
                Some("reject") => {
                    let Some(id) = id else {
                        return ParseResult::Error("expected \"review reject <id>\"".to_string());
                    };
                    if positionals.len() != 3 {
                        return ParseResult::Error("expected \"review reject <id>\"".to_string());
                    }
                    ParseResult::Review {
                        cwd: flags.cwd.clone(),
                        command: ReviewCommand::Reject {
                            id,
                            force: flags.force,
                            file: flags.file.clone(),
                            hunk: flags.hunk,
                        },
                    }
                }
                Some("dismiss") => {
                    let Some(id) = id else {
                        return ParseResult::Error("expected \"review dismiss <id>\"".to_string());
                    };
                    if positionals.len() != 3 {
                        return ParseResult::Error("expected \"review dismiss <id>\"".to_string());
                    }
                    ParseResult::Review {
                        cwd: flags.cwd.clone(),
                        command: ReviewCommand::Dismiss { id },
                    }
                }
                Some(other) => ParseResult::Error(format!(
                    "unknown review subcommand \"{other}\" (expected: list, show, diff, accept, reject, dismiss)"
                )),
                None => ParseResult::Error(
                    "unknown review subcommand \"\" (expected: list, show, diff, accept, reject, dismiss)".to_string(),
                ),
            }
        }
        "board" => {
            if flags.tui || flags.repl || flags.rpc {
                return ParseResult::Error(
                    "cannot combine board with --tui, --repl, or --rpc".to_string(),
                );
            }
            ParseResult::NativeSubcommand {
                cwd: flags.cwd.clone(),
            }
        }
        "setup" => {
            if flags.tui || flags.repl || flags.rpc {
                return ParseResult::Error(
                    "cannot combine setup with --tui, --repl, or --rpc".to_string(),
                );
            }
            if positionals.len() > 1 {
                return ParseResult::Error(format!(
                    "unexpected arguments for \"setup\": {}",
                    positionals[1..].join(" ")
                ));
            }
            ParseResult::NativeSubcommand {
                cwd: flags.cwd.clone(),
            }
        }
        "update" => {
            if flags.tui || flags.repl || flags.rpc {
                return ParseResult::Error(
                    "cannot combine update with --tui, --repl, or --rpc".to_string(),
                );
            }
            if positionals.len() > 1 {
                return ParseResult::Error(format!(
                    "unexpected arguments for \"update\": {}",
                    positionals[1..].join(" ")
                ));
            }
            ParseResult::Update {
                cwd: flags.cwd.clone(),
                check: flags.check,
                dry_run: flags.dry_run,
                force: flags.force,
                from_source: flags.from_source,
                allow_unsigned: flags.allow_unsigned,
                git_ref: flags.git_ref.clone(),
                repo: flags.repo.clone(),
                prefix: flags.prefix.clone(),
            }
        }
        "provider" | "models" | "model" | "doctor" | "browser" => {
            if flags.tui || flags.repl || flags.rpc {
                return ParseResult::Error(format!(
                    "cannot combine {head} with --tui, --repl, or --rpc"
                ));
            }
            ParseResult::NativeSubcommand {
                cwd: flags.cwd.clone(),
            }
        }
        _ => ParseResult::NativeSubcommand {
            cwd: flags.cwd.clone(),
        },
    }
}

pub fn parse_args(argv: &[String], stdin_is_tty: bool, cwd: &str) -> ParseResult {
    let mut flags = flag_default(cwd);
    let mut positionals: Vec<String> = Vec::new();
    let mut provider_only_flags: Vec<String> = Vec::new();
    let mut explicit_stdin = false;
    let mut end_of_flags = false;
    let mut i = 0usize;
    while i < argv.len() {
        let arg = argv[i].clone();
        if end_of_flags {
            positionals.push(arg);
            i += 1;
            continue;
        }
        if arg == "--" {
            end_of_flags = true;
            i += 1;
            continue;
        }
        if arg == "-h" || arg == "--help" {
            flags.help = true;
            i += 1;
            continue;
        }
        if arg == "-v" || arg == "--version" {
            flags.version = true;
            i += 1;
            continue;
        }
        if arg == "-y" || arg == "--yes" {
            flags.yes = true;
            i += 1;
            continue;
        }
        if arg == "--commit" {
            flags.commit = true;
            i += 1;
            continue;
        }
        if arg == "--json" {
            flags.json = true;
            i += 1;
            continue;
        }
        if arg == "--rpc" {
            flags.rpc = true;
            i += 1;
            continue;
        }
        if arg == "--tui" {
            flags.tui = true;
            i += 1;
            continue;
        }
        if arg == "-r" || arg == "--repl" {
            flags.repl = true;
            i += 1;
            continue;
        }
        if arg == "--sessions" {
            flags.list_sessions = true;
            i += 1;
            continue;
        }
        if arg == "--list-skills" {
            flags.list_skills = true;
            i += 1;
            continue;
        }
        if arg == "--no-skills" {
            flags.no_skills = true;
            i += 1;
            continue;
        }
        if arg == "--details" {
            flags.details = true;
            i += 1;
            continue;
        }
        if arg == "--allow-cloud" {
            flags.allow_cloud = true;
            i += 1;
            continue;
        }
        if arg == "--workspace" {
            if let Some(next) = argv.get(i + 1) {
                if crate::remote_ssh::is_ssh_workspace_spec(next) {
                    match crate::remote_ssh::parse_ssh_workspace_spec(next) {
                        Ok(target) => {
                            flags.ssh_workspace = Some(target.display_uri);
                            i += 2;
                            continue;
                        }
                        Err(e) => {
                            return ParseResult::Error(format!("invalid --workspace SSH URI: {e}"))
                        }
                    }
                }
            }
            flags.workspace = true;
            i += 1;
            continue;
        }
        if arg == "--mount" {
            flags.ssh_mount = true;
            if let Some(next) = argv.get(i + 1) {
                if !next.starts_with('-')
                    && (crate::remote_ssh::is_ssh_workspace_spec(next) || next.contains('@'))
                {
                    match crate::remote_ssh::parse_ssh_workspace_spec(next) {
                        Ok(target) => {
                            flags.ssh_workspace = Some(target.display_uri);
                            i += 2;
                            continue;
                        }
                        Err(e) => {
                            return ParseResult::Error(format!("invalid --mount SSH target: {e}"))
                        }
                    }
                }
            }
            i += 1;
            continue;
        }
        if arg == "--global" {
            flags.global = true;
            i += 1;
            continue;
        }
        if arg == "--dry-run" {
            flags.dry_run = true;
            i += 1;
            continue;
        }
        if arg == "--redact" {
            flags.redact = true;
            i += 1;
            continue;
        }
        if arg == "--inference" {
            flags.inference = true;
            i += 1;
            continue;
        }
        if arg == "--check" {
            flags.check = true;
            i += 1;
            continue;
        }
        if arg == "--force" {
            flags.force = true;
            i += 1;
            continue;
        }
        if arg == "--headless" {
            flags.headless = true;
            i += 1;
            continue;
        }
        if arg == "--index-status" {
            flags.index_status = true;
            i += 1;
            continue;
        }
        if arg == "--index-rebuild" {
            flags.index_rebuild = true;
            i += 1;
            continue;
        }
        if arg == "--index-clear" {
            flags.index_clear = true;
            i += 1;
            continue;
        }
        if arg == "--index-watch" {
            flags.index_watch = true;
            i += 1;
            continue;
        }
        if arg == "-" {
            explicit_stdin = true;
            i += 1;
            continue;
        }

        let mut name = arg.clone();
        let mut inline: Option<String> = None;
        if arg.starts_with("--") {
            if let Some(eq) = arg.find('=') {
                name = arg[..eq].to_string();
                inline = Some(arg[eq + 1..].to_string());
            }
        }

        match name.as_str() {
            "--workspace" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                if crate::remote_ssh::is_ssh_workspace_spec(&v) {
                    match crate::remote_ssh::parse_ssh_workspace_spec(&v) {
                        Ok(target) => flags.ssh_workspace = Some(target.display_uri),
                        Err(e) => {
                            return ParseResult::Error(format!("invalid --workspace SSH URI: {e}"))
                        }
                    }
                } else {
                    flags.cwd = v;
                }
            }
            "--mount" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                flags.ssh_mount = true;
                match crate::remote_ssh::parse_ssh_workspace_spec(&v) {
                    Ok(target) => flags.ssh_workspace = Some(target.display_uri),
                    Err(e) => {
                        return ParseResult::Error(format!("invalid --mount SSH target: {e}"))
                    }
                }
            }
            "--ssh" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                match crate::remote_ssh::parse_ssh_workspace_spec(&v) {
                    Ok(target) => flags.ssh_workspace = Some(target.display_uri),
                    Err(e) => return ParseResult::Error(format!("invalid --ssh target: {e}")),
                }
            }
            "--cwd" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                if crate::remote_ssh::is_ssh_workspace_spec(&v) {
                    match crate::remote_ssh::parse_ssh_workspace_spec(&v) {
                        Ok(target) => flags.ssh_workspace = Some(target.display_uri),
                        Err(e) => return ParseResult::Error(format!("invalid --cwd SSH URI: {e}")),
                    }
                } else {
                    flags.cwd = v;
                }
            }
            "--session" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                if !crate::session::is_valid_session_id(&v) {
                    return ParseResult::Error(format!(
                        "invalid session id \"{v}\" (must match [A-Za-z0-9][A-Za-z0-9._-]*)"
                    ));
                }
                flags.session = Some(v);
            }
            "--import-session" => {
                flags.import_session = Some(match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                });
            }
            "--provider" => {
                flags.provider = Some(match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                });
            }
            "--model" => {
                flags.model = Some(match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                });
            }
            "--base-url" => {
                flags.base_url = Some(match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                });
            }
            "--api-key" => {
                flags.api_key = Some(match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                });
            }
            "--permission-profile" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                if !matches!(v.as_str(), "read-only" | "supervised" | "autonomous") {
                    return ParseResult::Error(format!(
                        "--permission-profile must be one of read-only, supervised, autonomous, got \"{v}\""
                    ));
                }
                flags.permission_profile = Some(v);
            }
            "--theme" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                let norm = v.trim().to_ascii_lowercase();
                if !matches!(
                    norm.as_str(),
                    "dark"
                        | "light"
                        | "indigo"
                        | "midnight"
                        | "midnight-indigo"
                        | "aurora"
                        | "paper"
                        | "warm-paper"
                        | "amber"
                        | "amber-terminal"
                ) {
                    return ParseResult::Error(format!(
                        "--theme must be one of dark, light, indigo, aurora, paper, amber, got \"{v}\""
                    ));
                }
                flags.theme = Some(norm);
            }
            "--skill" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                let valid = !v.is_empty()
                    && v.chars()
                        .next()
                        .map(|c| c.is_ascii_alphabetic())
                        .unwrap_or(false)
                    && v.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
                if !valid {
                    return ParseResult::Error(format!(
                        "--skill must be a skill name like \"review\", got \"{v}\""
                    ));
                }
                flags.skill = Some(v);
            }
            "--file" => {
                flags.file = Some(match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                });
            }
            "--hunk" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                match v.trim().parse::<usize>() {
                    Ok(n) if n >= 1 => flags.hunk = Some(n),
                    _ => {
                        return ParseResult::Error(format!(
                            "--hunk must be a positive 1-based integer (>= 1), got \"{v}\""
                        ));
                    }
                }
            }
            "--image" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                if v.trim().is_empty() {
                    return ParseResult::Error("--image cannot be empty".to_string());
                }
                flags.images.push(v);
            }
            "--endpoint" => {
                flags.endpoint = Some(match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                });
            }
            "--preference" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                if !matches!(v.as_str(), "quality" | "balanced" | "fast") {
                    return ParseResult::Error(format!(
                        "--preference must be quality, balanced or fast, got \"{v}\""
                    ));
                }
                flags.preference = Some(v);
            }
            "--ref" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                let t = v.trim();
                if t.is_empty() {
                    return ParseResult::Error("ref cannot be empty".to_string());
                }
                if t.starts_with('-') {
                    return ParseResult::Error(format!(
                        "invalid ref \"{t}\" — cannot start with \"-\""
                    ));
                }
                if t.chars().any(char::is_whitespace) {
                    return ParseResult::Error(format!(
                        "invalid ref \"{t}\" — cannot contain whitespace"
                    ));
                }
                flags.git_ref = Some(t.to_string());
            }
            "--repo" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                let t = v.trim();
                if t.is_empty() {
                    return ParseResult::Error("repo cannot be empty".to_string());
                }
                if t.starts_with('-') {
                    return ParseResult::Error(format!(
                        "invalid repo \"{t}\" — cannot start with \"-\""
                    ));
                }
                if t.chars().any(char::is_whitespace) {
                    return ParseResult::Error(format!(
                        "invalid repo \"{t}\" — cannot contain whitespace"
                    ));
                }
                let ok_https = reqwest::Url::parse(t).is_ok_and(|u| {
                    u.scheme() == "https" && u.host_str().is_some_and(|h| !h.is_empty())
                });
                if !ok_https {
                    return ParseResult::Error(format!(
                        "invalid repo \"{t}\" — must be an https:// URL"
                    ));
                }
                flags.repo = Some(t.to_string());
            }
            "--prefix" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                if v.trim().is_empty() {
                    return ParseResult::Error("--prefix cannot be empty".to_string());
                }
                flags.prefix = Some(v.trim().to_string());
            }
            "--embedding-model" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                if v.trim().is_empty() {
                    return ParseResult::Error("--embedding-model cannot be empty".to_string());
                }
                flags.embedding_model = Some(v.trim().to_string());
            }
            "--embedding-provider" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                if v.trim().is_empty() {
                    return ParseResult::Error("--embedding-provider cannot be empty".to_string());
                }
                flags.embedding_provider = Some(v.trim().to_string());
            }
            "--max-iter" | "--max-iterations" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                match v.parse::<u32>() {
                    Ok(n) if n > 0 => flags.max_iterations = Some(n),
                    _ => {
                        return ParseResult::Error(format!(
                            "--max-iter must be a positive integer, got \"{v}\""
                        ))
                    }
                }
            }
            "--max-attempts" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                match v.parse::<u32>() {
                    Ok(n) if (1..=3).contains(&n) => flags.max_attempts = Some(n),
                    _ => {
                        return ParseResult::Error(format!(
                            "--max-attempts must be 1-3, got \"{v}\""
                        ))
                    }
                }
            }
            "--ollama" => {
                flags.ollama = true;
            }
            "--non-interactive" => {
                flags.non_interactive = true;
            }
            "--interactive" => {
                flags.interactive = true;
            }
            "--from-source" => {
                flags.from_source = true;
            }
            "--allow-unsigned" => {
                flags.allow_unsigned = true;
            }
            "--name" | "--add-model" | "--remove-model" | "--api-key-env" => {
                if let Err(e) = take_value(argv, &mut i, &name, inline) {
                    return ParseResult::Error(e);
                }
                provider_only_flags.push(name);
            }
            "--clear-credential" | "--enabled" | "--disabled" => {
                provider_only_flags.push(name);
            }
            "--status"
            | "--rebuild"
            | "--clear"
            | "--watch"
            | "--read-only"
            | "--explain"
            | "--apply-worktree-diff"
            | "--worktree"
            | "--preserve-worktree"
            | "--no-worktree"
            | "--auto-approve" => {
                // Subcommand-specific flags kept as positionals.
                positionals.push(arg);
            }
            "--bundle" => {
                if let Some(v) = inline {
                    positionals.push(format!("--bundle={v}"));
                } else {
                    positionals.push("--bundle".into());
                    if let Some(next) = argv.get(i + 1) {
                        if !next.starts_with('-') {
                            positionals.push(next.clone());
                            i += 1;
                        }
                    }
                }
            }
            "--port" | "--host" | "--token" | "--tail" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                positionals.push(name);
                positionals.push(v);
            }
            _ if name.starts_with('-') && name.len() > 1 => {
                return ParseResult::Error(format!("Unknown option: {name}"));
            }
            _ => {
                positionals.push(arg.clone());
            }
        }
        i += 1;
    }

    if flags.help {
        return ParseResult::Help;
    }
    if flags.version {
        return ParseResult::Version;
    }

    // Scoped command-only flags must be validated BEFORE early-exit flags like --sessions / --list-skills.
    let head_cmd = positionals.first().map(|s| s.as_str());
    if head_cmd != Some("setup") {
        if flags.ollama {
            return ParseResult::Error("--ollama is only valid with `champ setup`".to_string());
        }
        if flags.non_interactive {
            return ParseResult::Error(
                "--non-interactive is only valid with `champ setup`".to_string(),
            );
        }
        if flags.interactive {
            return ParseResult::Error(
                "--interactive is only valid with `champ setup`".to_string(),
            );
        }
    }
    if head_cmd != Some("provider") {
        if let Some(bad) = provider_only_flags.first() {
            return ParseResult::Error(format!("Unknown option: {bad}"));
        }
    }
    if head_cmd != Some("update") {
        if flags.git_ref.is_some() {
            return ParseResult::Error("--ref is only valid with `champ update`".to_string());
        }
        if flags.repo.is_some() {
            return ParseResult::Error("--repo is only valid with `champ update`".to_string());
        }
        if flags.prefix.is_some() {
            return ParseResult::Error("--prefix is only valid with `champ update`".to_string());
        }
        if flags.from_source {
            return ParseResult::Error(
                "--from-source is only valid with `champ update`".to_string(),
            );
        }
        if flags.allow_unsigned {
            return ParseResult::Error(
                "--allow-unsigned is only valid with `champ update`".to_string(),
            );
        }
    }
    if head_cmd != Some("index") {
        if flags.embedding_model.is_some() {
            return ParseResult::Error(
                "--embedding-model is only valid with `champ index`".to_string(),
            );
        }
        if flags.embedding_provider.is_some() {
            return ParseResult::Error(
                "--embedding-provider is only valid with `champ index`".to_string(),
            );
        }
    }
    if flags.hunk.is_some() && head_cmd != Some("review") {
        return ParseResult::Error(
            "--hunk is only valid with `champ review accept` or `champ review reject`".to_string(),
        );
    }
    if (flags.list_sessions || flags.list_skills || head_cmd.is_some_and(is_known_command))
        && flags.commit
    {
        return ParseResult::Error("--commit only supports one-shot agent runs".to_string());
    }
    if (flags.list_sessions
        || flags.list_skills
        || (head_cmd.is_some_and(is_known_command) && head_cmd != Some("review")))
        && flags.file.is_some()
    {
        return ParseResult::Error(
            "--file only supports one-shot agent runs and `champ review`".to_string(),
        );
    }
    if flags.commit && flags.permission_profile.as_deref() == Some("read-only") {
        return ParseResult::Error(
            "--commit cannot be combined with --permission-profile read-only".to_string(),
        );
    }

    if flags.list_sessions {
        if !positionals.is_empty() || explicit_stdin {
            return ParseResult::Error("cannot combine --sessions with a task".to_string());
        }
        if flags.repl {
            return ParseResult::Error("cannot combine --sessions with --repl".to_string());
        }
        if flags.tui {
            return ParseResult::Error("cannot combine --sessions with --tui".to_string());
        }
        if flags.rpc {
            return ParseResult::Error("cannot combine --rpc with --sessions".to_string());
        }
        return ParseResult::Sessions { cwd: flags.cwd };
    }
    if flags.list_skills {
        if !positionals.is_empty() || explicit_stdin {
            return ParseResult::Error("cannot combine --list-skills with a task".to_string());
        }
        if flags.repl {
            return ParseResult::Error("cannot combine --list-skills with --repl".to_string());
        }
        if flags.tui {
            return ParseResult::Error("cannot combine --list-skills with --tui".to_string());
        }
        if flags.rpc {
            return ParseResult::Error("cannot combine --rpc with --list-skills".to_string());
        }
        return ParseResult::ListSkills {
            cwd: flags.cwd,
            no_skills: flags.no_skills,
        };
    }

    // Mode/combination validation before unknown-command-as-task rejection.
    if flags.tui && flags.repl {
        return ParseResult::Error("cannot combine --tui and --repl".to_string());
    }
    if flags.rpc && (flags.tui || flags.repl) {
        return ParseResult::Error("cannot combine --rpc with --tui or --repl".to_string());
    }
    if flags.rpc
        && (flags.json
            || !positionals.is_empty()
            || explicit_stdin
            || flags.list_sessions
            || flags.list_skills
            || flags.skill.is_some())
    {
        return ParseResult::Error(
            "--rpc cannot be combined with --json, a task, or commands".to_string(),
        );
    }

    // Known top-level commands or positional ssh:// workspace URI.
    if let Some(head) = positionals.first().cloned() {
        if crate::remote_ssh::is_ssh_workspace_spec(&head) {
            match crate::remote_ssh::parse_ssh_workspace_spec(&head) {
                Ok(target) => {
                    flags.ssh_workspace = Some(target.display_uri);
                    positionals.remove(0);
                }
                Err(e) => return ParseResult::Error(format!("invalid SSH workspace URI: {e}")),
            }
        }
    }
    if let Some(head) = positionals.first().cloned() {
        if is_known_command(&head) {
            return parse_command(&head, &positionals, &flags);
        }
        // Reject single command-shaped token so typos never become tasks.
        if !end_of_flags && positionals.len() == 1 {
            let is_cmd_shape = !head.is_empty()
                && head
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_lowercase())
                    .unwrap_or(false)
                && head
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
            if is_cmd_shape {
                return ParseResult::Error(format!(
                    "unknown command \"{head}\". Run \"champ --help\" for commands, or pass a multi-word quoted argument or \"-- <prompt>\"."
                ));
            }
        }
    }

    if !explicit_stdin && !positionals.is_empty() {
        flags.task = Some(positionals.join(" "));
    }
    if flags.repl && (flags.task.is_some() || explicit_stdin) {
        return ParseResult::Error("cannot combine --repl with a task".to_string());
    }
    if flags.tui && (flags.task.is_some() || explicit_stdin) {
        return ParseResult::Error("cannot combine --tui with a task".to_string());
    }

    let mode = if flags.rpc {
        Mode::Rpc
    } else if flags.tui {
        Mode::Tui
    } else if flags.repl {
        Mode::Repl
    } else if explicit_stdin || (!stdin_is_tty && flags.task.is_none() && flags.skill.is_none()) {
        Mode::Stdin
    } else if flags.task.is_some() || flags.skill.is_some() {
        Mode::Oneshot
    } else {
        Mode::Tui
    };
    flags.mode = Some(mode.clone());

    if flags.json && matches!(mode, Mode::Tui | Mode::Repl) {
        return ParseResult::Error("--json only supports one-shot agent runs".to_string());
    }
    if flags.commit && matches!(mode, Mode::Tui | Mode::Repl | Mode::Rpc) {
        return ParseResult::Error(
            "--commit only supports one-shot agent runs (cannot combine with --tui, --repl, or --rpc)".to_string(),
        );
    }
    if flags.file.is_some() && matches!(mode, Mode::Tui | Mode::Repl | Mode::Rpc) {
        return ParseResult::Error(
            "--file only supports one-shot agent runs (cannot combine with --tui, --repl, or --rpc)".to_string(),
        );
    }

    ParseResult::Run(Box::new(flags))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_help() {
        let r = parse_args(&args(&["--help"]), true, "/ws");
        assert_eq!(r, ParseResult::Help);
    }

    #[test]
    fn parses_version() {
        let r = parse_args(&args(&["--version"]), true, "/ws");
        assert_eq!(r, ParseResult::Version);
    }

    #[test]
    fn parses_list_sessions() {
        let r = parse_args(&args(&["--sessions"]), true, "/ws");
        assert_eq!(
            r,
            ParseResult::Sessions {
                cwd: "/ws".to_string()
            }
        );
    }

    #[test]
    fn parses_list_sessions_with_cwd() {
        let r = parse_args(&args(&["--sessions", "--cwd", "/x"]), true, "/ws");
        assert_eq!(
            r,
            ParseResult::Sessions {
                cwd: "/x".to_string()
            }
        );
    }

    #[test]
    fn rejects_sessions_with_task() {
        let r = parse_args(&args(&["--sessions", "do"]), true, "/ws");
        match r {
            ParseResult::Error(m) => assert!(m.contains("cannot combine --sessions")),
            _ => panic!("expected error"),
        }
    }

    #[test]
    fn parses_core_flags() {
        let r = parse_args(
            &args(&[
                "--cwd",
                "/x",
                "--session",
                "s1",
                "--provider",
                "p",
                "--model",
                "m",
                "--base-url",
                "http://x",
                "--api-key",
                "k",
                "--max-iter",
                "3",
                "--json",
                "--yes",
                "say hello",
            ]),
            true,
            "/ws",
        );
        match r {
            ParseResult::Run(f) => {
                let f = *f;
                assert_eq!(f.cwd, "/x");
                assert_eq!(f.session.as_deref(), Some("s1"));
                assert_eq!(f.provider.as_deref(), Some("p"));
                assert_eq!(f.model.as_deref(), Some("m"));
                assert_eq!(f.base_url.as_deref(), Some("http://x"));
                assert_eq!(f.api_key.as_deref(), Some("k"));
                assert_eq!(f.max_iterations, Some(3));
                assert!(f.json);
                assert!(f.yes);
                assert_eq!(f.task.as_deref(), Some("say hello"));
                assert_eq!(f.mode, Some(crate::args::Mode::Oneshot));
            }
            _ => panic!("expected run"),
        }
    }

    #[test]
    fn parses_repl_and_tui_flags() {
        let r = parse_args(&args(&["--repl"]), true, "/ws");
        match r {
            ParseResult::Run(f) => assert!(f.repl),
            _ => panic!("expected run"),
        }
        let r = parse_args(&args(&["--tui"]), true, "/ws");
        match r {
            ParseResult::Run(f) => assert!(f.tui),
            _ => panic!("expected run"),
        }
    }

    #[test]
    fn rejects_unknown_option() {
        let r = parse_args(&args(&["--nope"]), true, "/ws");
        match r {
            ParseResult::Error(m) => assert!(m.contains("Unknown option: --nope")),
            _ => panic!("expected error"),
        }
    }

    #[test]
    fn rejects_bad_max_iter() {
        let r = parse_args(&args(&["--max-iter", "0"]), true, "/ws");
        match r {
            ParseResult::Error(m) => assert!(m.contains("positive integer")),
            _ => panic!("expected error"),
        }
    }

    #[test]
    fn parses_list_skills() {
        let r = parse_args(&args(&["--list-skills"]), true, "/ws");
        assert_eq!(
            r,
            ParseResult::ListSkills {
                cwd: "/ws".to_string(),
                no_skills: false,
            }
        );
    }

    #[test]
    fn parses_list_skills_no_skills() {
        let r = parse_args(&args(&["--list-skills", "--no-skills"]), true, "/ws");
        assert_eq!(
            r,
            ParseResult::ListSkills {
                cwd: "/ws".to_string(),
                no_skills: true,
            }
        );
    }

    #[test]
    fn piped_stdin_becomes_stdin_mode() {
        let r = parse_args(&args(&[]), false, "/ws");
        match r {
            ParseResult::Run(f) => {
                assert_eq!(f.mode, Some(crate::args::Mode::Stdin));
                assert_eq!(f.task, None);
            }
            _ => panic!("expected run"),
        }
    }

    #[test]
    fn explicit_dash_becomes_stdin_mode() {
        let r = parse_args(&args(&["-"]), true, "/ws");
        match r {
            ParseResult::Run(f) => {
                assert_eq!(f.mode, Some(crate::args::Mode::Stdin));
                assert_eq!(f.task, None);
            }
            _ => panic!("expected run"),
        }
    }

    #[test]
    fn json_repl_is_rejected() {
        let r = parse_args(&args(&["--json", "--repl"]), true, "/ws");
        match r {
            ParseResult::Error(m) => assert!(m.contains("--json only supports one-shot")),
            _ => panic!("expected error"),
        }
    }

    #[test]
    fn json_tui_is_rejected() {
        let r = parse_args(&args(&["--json", "--tui"]), true, "/ws");
        match r {
            ParseResult::Error(m) => assert!(m.contains("--json only supports one-shot")),
            _ => panic!("expected error"),
        }
    }

    #[test]
    fn rpc_with_task_is_rejected() {
        let r = parse_args(&args(&["--rpc", "hello"]), true, "/ws");
        match r {
            ParseResult::Error(m) => assert!(m.contains("--rpc")),
            _ => panic!("expected error"),
        }
    }

    #[test]
    fn known_command_delegates_to_ts_cli() {
        for cmd in [
            "setup", "doctor", "provider", "models", "model", "board", "browser",
        ] {
            let r = parse_args(&args(&[cmd]), true, "/ws");
            assert!(
                matches!(r, ParseResult::NativeSubcommand { .. }),
                "expected TS delegate for {cmd}, got {r:?}"
            );
        }
    }

    #[test]
    fn parses_update_as_native_command() {
        let r = parse_args(&args(&["update", "--check"]), true, "/ws");
        match r {
            ParseResult::Update { check, force, .. } => {
                assert!(check);
                assert!(!force);
            }
            other => panic!("expected Update, got {other:?}"),
        }
    }

    #[test]
    fn parses_index_as_native_command() {
        let r = parse_args(&args(&["index"]), true, "/ws");
        assert!(matches!(r, ParseResult::Index { .. }));
        let r = parse_args(&args(&["index", "--status"]), true, "/ws");
        assert!(matches!(r, ParseResult::Index { .. }));
    }

    #[test]
    fn parses_config_commands() {
        let r = parse_args(&args(&["config", "show"]), true, "/ws");
        assert!(matches!(
            r,
            ParseResult::Config {
                command: ConfigCommand::Show,
                ..
            }
        ));
        let r = parse_args(&args(&["config", "get", "provider"]), true, "/ws");
        assert!(matches!(
            r,
            ParseResult::Config {
                command: ConfigCommand::Get { .. },
                ..
            }
        ));
        let r = parse_args(&args(&["config", "export", "--redact"]), true, "/ws");
        assert!(matches!(
            r,
            ParseResult::Config {
                command: ConfigCommand::Export,
                ..
            }
        ));
        let r = parse_args(&args(&["config", "export"]), true, "/ws");
        match r {
            ParseResult::Error(m) => assert!(m.contains("requires --redact")),
            other => panic!("expected error, got {other:?}"),
        }
    }

    #[test]
    fn parses_policy_and_review_commands() {
        let r = parse_args(&args(&["policy", "show"]), true, "/ws");
        assert!(matches!(
            r,
            ParseResult::Policy {
                command: PolicyCommand::Show,
                ..
            }
        ));
        let r = parse_args(&args(&["policy", "validate"]), true, "/ws");
        assert!(matches!(
            r,
            ParseResult::Policy {
                command: PolicyCommand::Validate,
                ..
            }
        ));
        let r = parse_args(&args(&["review", "list"]), true, "/ws");
        assert!(matches!(
            r,
            ParseResult::Review {
                command: ReviewCommand::List { id: None },
                ..
            }
        ));
        let r = parse_args(
            &args(&["review", "accept", "rev_1", "--force"]),
            true,
            "/ws",
        );
        assert!(matches!(
            r,
            ParseResult::Review {
                command: ReviewCommand::Accept { force: true, .. },
                ..
            }
        ));
    }

    #[test]
    fn unknown_single_token_command_is_rejected() {
        let r = parse_args(&args(&["docter"]), true, "/ws");
        match r {
            ParseResult::Error(m) => assert!(m.contains("unknown command")),
            _ => panic!("expected error"),
        }
    }

    #[test]
    fn end_of_flags_allows_command_shaped_prompt() {
        // -- ends flags; "doctor" is still a known command in TS and is parsed as command.
        let r = parse_args(&args(&["--", "doctor"]), true, "/ws");
        match r {
            ParseResult::NativeSubcommand { .. } => {}
            other => panic!("expected TS delegate, got {other:?}"),
        }
    }

    #[test]
    fn end_of_flags_allows_unknown_command_shaped_prompt() {
        let r = parse_args(&args(&["--", "docter"]), true, "/ws");
        match r {
            ParseResult::Run(f) => assert_eq!(f.task.as_deref(), Some("docter")),
            other => panic!("expected run, got {other:?}"),
        }
    }

    #[test]
    fn rejects_bad_theme_and_preference_and_profile() {
        for (flag, bad) in [
            ("--theme", "blue"),
            ("--preference", "slow"),
            ("--permission-profile", "nope"),
        ] {
            let r = parse_args(&args(&[flag, bad]), true, "/ws");
            match r {
                ParseResult::Error(_) => {}
                _ => panic!("expected error for {flag}"),
            }
        }
    }

    #[test]
    fn accepts_all_six_theme_presets_case_insensitively() {
        for preset in [
            "dark",
            "light",
            "indigo",
            "Midnight-Indigo",
            "aurora",
            "paper",
            "Warm-Paper",
            "amber",
            "AMBER-TERMINAL",
        ] {
            let r = parse_args(&args(&["--theme", preset]), true, "/ws");
            match r {
                ParseResult::Run(f) => {
                    assert_eq!(
                        f.theme.as_deref(),
                        Some(preset.to_ascii_lowercase().as_str())
                    );
                }
                other => panic!("expected Run for --theme {preset}, got {other:?}"),
            }
        }
    }

    #[test]
    fn rejects_bad_max_attempts() {
        let r = parse_args(&args(&["--max-attempts", "4"]), true, "/ws");
        match r {
            ParseResult::Error(m) => assert!(m.contains("1-3")),
            _ => panic!("expected error"),
        }
    }

    #[test]
    fn accepts_known_ts_flags() {
        let r = parse_args(
            &args(&[
                "--commit",
                "--permission-profile",
                "autonomous",
                "--theme",
                "dark",
                "--import-session",
                "/tmp/s.json",
                "--skill",
                "review",
                "--file",
                "README.md",
                "--endpoint",
                "ep1",
                "--details",
                "--preference",
                "balanced",
                "--max-attempts",
                "2",
                "--allow-cloud",
                "--workspace",
                "--dry-run",
                "--redact",
                "--inference",
                "--check",
                "--force",
                "do it",
            ]),
            true,
            "/ws",
        );
        match r {
            ParseResult::Run(f) => {
                assert!(f.commit);
                assert_eq!(f.permission_profile.as_deref(), Some("autonomous"));
                assert_eq!(f.theme.as_deref(), Some("dark"));
                assert_eq!(f.import_session.as_deref(), Some("/tmp/s.json"));
                assert_eq!(f.skill.as_deref(), Some("review"));
                assert_eq!(f.file.as_deref(), Some("README.md"));
                assert_eq!(f.endpoint.as_deref(), Some("ep1"));
                assert!(
                    f.details
                        && f.allow_cloud
                        && f.workspace
                        && f.dry_run
                        && f.redact
                        && f.inference
                        && f.check
                        && f.force
                );
                assert_eq!(f.preference.as_deref(), Some("balanced"));
                assert_eq!(f.max_attempts, Some(2));
                assert_eq!(f.task.as_deref(), Some("do it"));
            }
            other => panic!("expected run, got {other:?}"),
        }

        // Update-only flags work with `update` and error outside `update`.
        assert!(matches!(
            parse_args(
                &args(&[
                    "update",
                    "--ref",
                    "main",
                    "--repo",
                    "https://github.com/x/y.git",
                    "--prefix",
                    "/tmp/p",
                    "--from-source",
                    "--allow-unsigned",
                ]),
                true,
                "/ws"
            ),
            ParseResult::Update {
                from_source: true,
                allow_unsigned: true,
                ref git_ref,
                ref repo,
                ref prefix,
                ..
            } if git_ref.as_deref() == Some("main")
                && repo.as_deref() == Some("https://github.com/x/y.git")
                && prefix.as_deref() == Some("/tmp/p")
        ));
        assert!(matches!(
            parse_args(&args(&["--ref", "main", "do it"]), true, "/ws"),
            ParseResult::Error(_)
        ));
        assert!(matches!(
            parse_args(&args(&["update", "--prefix", ""]), true, "/ws"),
            ParseResult::Error(_)
        ));
        assert!(matches!(
            parse_args(&args(&["update", "--prefix", "   "]), true, "/ws"),
            ParseResult::Error(_)
        ));

        // Index-only flags work with `index` and error outside `index`.
        assert!(matches!(
            parse_args(
                &args(&[
                    "index",
                    "--embedding-model",
                    "m",
                    "--embedding-provider",
                    "p",
                ]),
                true,
                "/ws"
            ),
            ParseResult::Index { .. }
        ));
        assert!(matches!(
            parse_args(&args(&["--embedding-model", "m", "do it"]), true, "/ws"),
            ParseResult::Error(_)
        ));
    }

    #[test]
    fn parses_team_no_worktree_and_mcp_auto_approve() {
        let r_run = parse_args(
            &args(&["team", "run", "--no-worktree", "parallel", "fix bug"]),
            true,
            "/ws",
        );
        match r_run {
            ParseResult::Team { argv, .. } => {
                assert!(argv.iter().any(|a| a == "--no-worktree"));
            }
            other => panic!("expected team, got {other:?}"),
        }

        let r_resume = parse_args(
            &args(&["team", "resume", "--no-worktree", "run_1"]),
            true,
            "/ws",
        );
        match r_resume {
            ParseResult::Team { argv, .. } => {
                assert!(argv.iter().any(|a| a == "--no-worktree"));
            }
            other => panic!("expected team, got {other:?}"),
        }

        let r_mcp = parse_args(&args(&["mcp", "serve", "--auto-approve"]), true, "/ws");
        assert!(
            matches!(r_mcp, ParseResult::NativeSubcommand { .. }),
            "expected mcp delegate, got {r_mcp:?}"
        );
    }

    #[test]
    fn parses_ssh_mount_and_scp_targets() {
        match parse_args(&args(&["--mount", "ops@prod-01:/etc/nginx"]), true, "/ws") {
            ParseResult::Run(f) => {
                assert!(f.ssh_mount);
                assert_eq!(
                    f.ssh_workspace.as_deref(),
                    Some("ssh://ops@prod-01/etc/nginx")
                );
            }
            other => panic!("expected Run, got {other:?}"),
        }

        match parse_args(
            &args(&["--ssh", "ssh://prod-alias/srv/app", "--mount"]),
            true,
            "/ws",
        ) {
            ParseResult::Run(f) => {
                assert!(f.ssh_mount);
                assert_eq!(f.ssh_workspace.as_deref(), Some("ssh://prod-alias/srv/app"));
            }
            other => panic!("expected Run, got {other:?}"),
        }
    }

    #[test]
    fn parses_repeatable_image_flags() {
        match parse_args(
            &args(&[
                "--image",
                "shot1.png",
                "--image=assets/shot2.webp",
                "describe these",
            ]),
            true,
            "/ws",
        ) {
            ParseResult::Run(f) => {
                assert_eq!(f.images, vec!["shot1.png", "assets/shot2.webp"]);
                assert_eq!(f.task.as_deref(), Some("describe these"));
            }
            other => panic!("expected Run, got {other:?}"),
        }
    }

    #[test]
    fn parses_memory_subcommands_and_scopes() {
        match parse_args(&args(&["memory", "list", "--global"]), true, "/ws") {
            ParseResult::Memory {
                scope: Some(crate::memory_bank::MemoryScope::Global),
                command: crate::memory_bank::MemoryCommand::List,
                ..
            } => {}
            other => panic!("expected Memory List global, got {other:?}"),
        }

        match parse_args(
            &args(&["memory", "save", "arch-notes", "use", "rustls", "--workspace"]),
            true,
            "/ws",
        ) {
            ParseResult::Memory {
                scope: Some(crate::memory_bank::MemoryScope::Workspace),
                command: crate::memory_bank::MemoryCommand::Save { slug, content },
                ..
            } => {
                assert_eq!(slug, "arch-notes");
                assert_eq!(content, "use rustls");
            }
            other => panic!("expected Memory Save workspace, got {other:?}"),
        }

        match parse_args(
            &args(&["memory", "list", "--global", "--workspace"]),
            true,
            "/ws",
        ) {
            ParseResult::Error(e) => assert!(e.contains("cannot combine --global and --workspace")),
            other => panic!("expected Error, got {other:?}"),
        }
    }

    #[test]
    fn parses_review_file_and_hunk_flags_and_rejects_zero() {
        match parse_args(
            &args(&["review", "accept", "rev_1", "--file", "src/a.rs", "--hunk", "2"]),
            true,
            "/ws",
        ) {
            ParseResult::Review {
                command:
                    ReviewCommand::Accept {
                        id,
                        file,
                        hunk,
                        force,
                    },
                ..
            } => {
                assert_eq!(id, "rev_1");
                assert_eq!(file.as_deref(), Some("src/a.rs"));
                assert_eq!(hunk, Some(2));
                assert!(!force);
            }
            other => panic!("expected Review Accept with hunk, got {other:?}"),
        }

        match parse_args(
            &args(&["review", "reject", "rev_1", "--hunk", "0"]),
            true,
            "/ws",
        ) {
            ParseResult::Error(e) => assert!(e.contains("--hunk")),
            other => panic!("expected Error for --hunk 0, got {other:?}"),
        }
    }
}
