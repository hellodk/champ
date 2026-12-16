pub mod args;
pub mod session;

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

Options:
  -h, --help              Show this help
  -v, --version           Print the version
  -y, --yes               Auto-approve destructive tools
      --json              Emit structured JSONL events on stdout (one-shot runs)
      --rpc               Newline-delimited JSON RPC on stdin/stdout
      --tui               Force the full-screen TUI
  -r, --repl              Force the line REPL instead of the TUI
      --cwd <dir>         Workspace root (default: current directory)
  -s, --session <id>      Resume (or create) a named session in the workspace
      --provider <name>   Override the active endpoint (from config.yaml)
      --model <id>        Override the model id
      --base-url <url>    Override the provider base URL
      --api-key <key>     Override the API key (prefer the config/credential store)
      --max-iter <n>      Maximum tool-calling iterations (default: 40)
      --list-sessions     List stored sessions for the workspace
      --list-skills       List available skills

Note: this is the Rust MVP CLI (side-by-side with the TS CLI). Commands not yet
ported return a clear "not yet implemented in rust CLI" error.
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
        assert!(USAGE.contains("not yet implemented in rust CLI"));
    }
}
