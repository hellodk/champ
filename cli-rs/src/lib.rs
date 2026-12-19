pub mod agent;
pub mod args;
pub mod allowlist;
pub mod audit_log;
pub mod board_cmd;
pub mod config_cmd;
pub mod doctor_cmd;
pub mod hooks;
pub mod index_cmd;
pub mod index_search;
pub mod local_profile;
pub mod lsp_manager;
pub mod mcp_client;
pub mod mcp_server;
pub mod plugins;
pub mod policy_cmd;
pub mod provider_cmd;
pub mod review_cmd;
pub mod routing_cmd;
pub mod routing_state;
pub mod rpc;
pub mod security;
pub mod server;
pub mod session;
pub mod session_log;
pub mod setup_cmd;
pub mod skills;
pub mod team_cmd;
pub mod team_runner;
pub mod ts_delegate;
#[cfg(feature = "tui")]
pub mod tui;
#[cfg(feature = "tui")]
pub mod tui_app;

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

Commands (partial parity; unported commands return a clear error):
  config show|get|set|validate|doctor|export --redact|migrate|scrub-secrets|routing
  policy show|validate
  review list|show|diff|accept|reject|dismiss [id] [--force]

Options:
  -h, --help              Show this help
  -v, --version           Print the version
  -y, --yes               Auto-approve destructive tools
      --json              Emit structured JSONL events on stdout (one-shot runs)
      --rpc               Newline-delimited JSON RPC on stdin/stdout
      --tui               Force the full-screen TUI
  -r, --repl              Force the line REPL instead of the TUI
      --cwd <dir>         Workspace root (default: current directory)
      --session <id>      Resume (or create) a named session in the workspace
      --provider <name>   Override the active endpoint (from config.yaml)
      --model <id>        Override the model id
      --base-url <url>    Override the provider base URL
      --api-key <key>     Override the API key (prefer the config/credential store)
      --max-iter <n>      Maximum tool-calling iterations (default: 40)
      --list-skills       List available skills
      --no-skills         Skip workspace/user skill directories

Note: native Rust binary (no Node at runtime). Agent one-shot, local setup,
policy, config, Jira/Confluence search tools. Set CHAMP_USE_TS_CLI=1 only to
fall back to dist/cli.js during migration.
"#;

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
        assert!(USAGE.contains("--help"));
        assert!(USAGE.contains("--version"));
        assert!(USAGE.contains("--sessions"));
        assert!(USAGE.contains("CHAMP_USE_TS_CLI"));
    }
}
