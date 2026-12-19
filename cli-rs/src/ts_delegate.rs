use std::path::PathBuf;
use std::process::{Command, Stdio};

/// Locate `dist/cli.js` for side-by-side TS fallback (`CHAMP_TS_CLI` or repo layout).
pub fn find_ts_cli() -> Option<PathBuf> {
    if let Ok(raw) = std::env::var("CHAMP_TS_CLI") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let from_repo = manifest.parent().map(|p| p.join("dist/cli.js"));
    if from_repo.as_ref().is_some_and(|p| p.is_file()) {
        return from_repo;
    }
    if let Ok(exe) = std::env::current_exe() {
        for dir in exe.ancestors() {
            let candidate = dir.join("dist/cli.js");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn node_binary() -> String {
    std::env::var("CHAMP_NODE").unwrap_or_else(|_| "node".to_string())
}

/// Re-exec the TypeScript CLI with the same argv tail the user passed to `champ`.
pub fn forward(argv: &[String], cwd: &str) -> (i32, String) {
    let Some(cli_js) = find_ts_cli() else {
        return (
            1,
            "TypeScript CLI not found (build with `pnpm run compile` or set CHAMP_TS_CLI to dist/cli.js)\n"
                .to_string(),
        );
    };
    let node = node_binary();
    let mut cmd = Command::new(&node);
    cmd.arg(&cli_js);
    for arg in argv {
        cmd.arg(arg);
    }
    cmd.current_dir(cwd);
    cmd.stdin(Stdio::inherit());
    cmd.stdout(Stdio::inherit());
    cmd.stderr(Stdio::inherit());
    match cmd.status() {
        Ok(status) => (
            status.code().unwrap_or(1),
            String::new(),
        ),
        Err(e) => (1, format!("failed to run {node} {}: {e}\n", cli_js.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_repo_dist_cli_when_present() {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let expected = manifest.parent().unwrap().join("dist/cli.js");
        if expected.is_file() {
            assert_eq!(find_ts_cli().as_deref(), Some(expected.as_path()));
        }
    }
}