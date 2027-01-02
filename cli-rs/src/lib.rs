pub mod agent;
pub mod allowlist;
pub mod args;
pub mod ast_symbols;
pub mod audit_bundle;
pub mod audit_log;
pub mod board_cmd;
pub mod cancel;
pub mod config_cmd;
pub mod config_migrations;
pub mod diag_log;
pub mod doctor_cmd;
pub mod enterprise_skills;
pub mod error;
pub mod file_lock;
pub mod gitignore;
pub mod hooks;
pub mod index_cmd;
pub mod index_fts;
pub mod index_search;
pub mod local_profile;
pub mod lsp_manager;
pub mod mcp_client;
pub mod mcp_events;
pub mod mcp_server;
pub mod memory_bank;
pub mod multimodal;
pub mod plugin_lifecycle;
pub mod plugins;
pub mod policy_cmd;
pub mod provider_cmd;
pub mod providers;
pub mod release_signing;
pub mod remote_ssh;
pub mod review_cmd;
pub mod routing_cmd;
pub mod routing_state;
pub mod rpc;
pub mod runtime;
pub mod security;
pub mod server;
pub mod server_sse;
pub mod session;
pub mod session_log;
pub mod setup_cmd;
pub mod skills;
pub mod storage;
pub mod team_cmd;
pub mod team_runner;
pub mod telemetry;
pub mod time_util;
pub mod tls;
#[cfg(feature = "tui")]
pub mod tui;
#[cfg(feature = "tui")]
pub mod tui_app;
pub mod update_cmd;

pub const USAGE: &str = r#"champ — headless Champ agent CLI

Usage:
  champ "<task>"          Run a single task and exit
  champ                   Full-screen TUI (when stdin is a terminal)
  champ --tui             Force the full-screen TUI
  champ --repl            Line REPL instead of the TUI (also with piped input)
  champ --rpc             Newline-delimited JSON RPC on stdin/stdout
  champ -                 Read the task from stdin
  echo "<t>" | champ      Same as above (piped stdin)
  champ --sessions        List stored sessions for the workspace

Commands:
  setup [--yes --ollama]                  Guided setup or quick Ollama defaults
  doctor                                  Check config, LLM/embeddings HTTP, bwrap, deps & SSH
  provider list|add|edit|remove|test|discover|onboard <url>
                                          Manage provider endpoints
  models [refresh] [--details]            List or refresh configured models
  model use|assign|smart|scope|pool|failover
                                          Select or route models
  update [--check|--force|--ref <r>]      Update CLI installation
  team list|run|history|resume [--worktree|--no-worktree]
                                          Run multi-agent teams
  board list|add|move|assign|remove       Manage workspace Kanban board
  index [--status|--rebuild|--clear|--watch]
                                          Inspect, rebuild, clear, or watch semantic index
  index search <query> [--explain]        Hybrid vector + keyword codebase search
  config show|get|set|edit|validate|doctor|export --redact|migrate|scrub-secrets|routing
                                          Manage ~/.champ/config.yaml & providers.json
  memory list|show <slug>|save <slug> <text>|rm <slug> [--global|--workspace]
                                          Manage persistent cross-session memory bank
  policy show|validate|test <cases.json> [--headless] [--json]
                                          Inspect, validate, or test layered tool policy
  review list|show|diff|accept|reject|dismiss [id] [--file <p>] [--hunk <n>] [--force]
                                          Review pending file edits (whole review or per-hunk)
  mcp status|list|tools|call <tool> [json]|serve [--read-only]
                                          Inspect/call MCP servers or run Champ as MCP server
  lsp status|list|diagnostics [path]|doctor
                                          Inspect LSP servers and workspace diagnostics
  plugin list|inspect <name>|list-readonly|allow-readonly <p>:<t>|revoke-readonly <p>:<t>
                                          Inspect plugins or manage trusted read-only plugin tools
  server [--host <h> --port <p>] [--allow-remote]
                                          Start headless HTTP/SSE agent server
  connect <url> [--token <t>] [--session <id>]
                                          Connect to a remote Champ server
  sessions [export <id> --redact|prune]   List, export, or prune workspace sessions
  routing explain                         Explain the last SmartRouter decision
  logs [--tail <N>] [--clear]             Show or clear diagnostic logs (~/.champ/logs/champ.log)

Interactive TUI / REPL:
  ^P                      Action palette (primary navigation: models, endpoints, inspect, tools)
  !<cmd> / ! <cmd>        Run a local shell command directly (e.g. `! ls -ltr`)
  /<skill> [args]         Invoke a skill (`/skills` lists built-in, user & plugin skills)
  /help /model /endpoints /onboard /settings /doctor /sessions /tasks /compact /rewind /mode
  /plan /details /memory /commit [msg] /diff [path] /mcp /lsp /plugins /jobs /logs /queue /copy [code] /mouse [on|off] /clear /quit

Options:
  -h, --help              Show this help
  -v, --version           Print the version
  -y, --yes               Auto-approve destructive tools
      --permission-profile <name>  read-only | supervised | autonomous
      --json              Emit structured JSONL events on stdout (one-shot runs)
      --rpc               Newline-delimited JSON RPC on stdin/stdout
      --tui               Force the full-screen TUI
      --theme <preset>      Force TUI palette (dark|light|indigo|aurora|paper|amber)
  -r, --repl              Force the line REPL instead of the TUI
      --cwd <dir>         Workspace root (default: current directory)
      --session <id>      Resume (or create) a named session in the workspace
      --import-session <file>  Import a legacy extension session JSON
      --provider <name>   Override the active endpoint (from config.yaml)
      --model <id>        Override the model id
      --base-url <url>    Override the provider base URL
      --api-key <key>     Override the API key (prefer env/credential store)
      --max-iter <n>      Maximum tool-calling iterations (default: 40)
      --skill <name>      Run a skill in one-shot mode
      --file <path>       Target file context for skills, rules, and `champ review`
      --hunk <n>          1-based hunk index for `champ review accept|reject`
      --list-skills       List available skills and exit
      --no-skills         Skip workspace/user skill directories
      --endpoint <id>     Filter models by endpoint
      --details           Show detailed model/routing status
      --preference <p>    SmartRoute preference: quality | balanced | fast
      --max-attempts <n>  Failover retry limit (1-3)
      --allow-cloud       Opt in to cloud targets in global routing scope
      --workspace         Write model selection to workspace .champ/provider.json (or target workspace memory)
      --global            Target global ~/.champ/memory store in `champ memory`
      --dry-run           Preview migrate, scrub-secrets, or update
      --redact            Required for `config export` and `sessions export`
      --inference         Run minimal inference probe in `provider test`
      --check             Check for updates without installing
      --force             Force update or review accept/reject
      --ref <ref>         Git ref for `champ update`
      --repo <url>        Git repository URL for `champ update`
      --prefix <dir>      Install prefix override
      --embedding-model <id>  Override embedding model
      --embedding-provider <name>  Override embedding provider

Note: native Rust binary (no Node at runtime). `champ update` installs signed release
binaries from GitHub. Legacy TypeScript / Ink CLI: run `champ-ts` directly (`CHAMP_USE_TS_CLI`
no longer re-execs from `champ`).
"#;

#[cfg(test)]
mod docs_contract_tests {
    #[test]
    fn architecture_does_not_describe_dist_cli_as_the_headless_runtime() {
        let architecture = include_str!("../../docs/ARCHITECTURE.md");
        assert!(
            !architecture.contains("Headless CLI (src/cli.ts")
                && !architecture.contains("standalone CLI (`dist/cli.js`)"),
            "Rust is the headless CLI runtime; dist/cli.js is a legacy extension-development artifact"
        );
    }
}

pub fn version_string() -> String {
    // Prefer build-time version env, else fallback.
    let v = option_env!("CHAMP_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"));
    // When running from the repo we want to mirror package version if provided via env.
    v.to_string()
}

pub fn format_version() -> String {
    format!("champ {}\n", version_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_and_usage_text() {
        let v = format_version();
        assert!(v.starts_with("champ "));
        assert!(v.ends_with('\n'));
        assert!(USAGE.contains("champ — headless Champ agent CLI"));
        for cmd in [
            "setup",
            "doctor",
            "provider",
            "models",
            "model",
            "update",
            "team",
            "board",
            "index",
            "index search",
            "config",
            "policy",
            "review",
            "mcp",
            "lsp",
            "plugin",
            "server",
            "connect",
            "sessions",
            "routing",
        ] {
            assert!(USAGE.contains(cmd), "USAGE missing command: {cmd}");
        }
        for flag_or_escape in [
            "--help",
            "--version",
            "--tui",
            "--repl",
            "--rpc",
            "--session",
            "--sessions",
            "--worktree",
            "--redact",
            "--explain",
            "!<cmd>",
            "! <cmd>",
            "champ-ts",
            "no longer re-execs",
        ] {
            assert!(
                USAGE.contains(flag_or_escape),
                "USAGE missing flag/feature: {flag_or_escape}"
            );
        }
    }
}
