//! Gate: hot-path CLI commands run natively without CHAMP_USE_TS_CLI (issue rust-zero-delegate).
//!
//! Complements `parity_integration.rs` library tests by exercising the shipped `champ` binary.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn champ_bin() -> &'static str {
    env!("CARGO_BIN_EXE_champ")
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "champ-zero-ts-{name}-{}-{}",
        std::process::id(),
        champ_cli_rs::security::random_hex(4)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn index_status_and_lsp_list_run_without_ts_delegate() {
    let home = temp_dir("home");
    let ws = temp_dir("ws");
    fs::write(ws.join("sample.rs"), "fn main() {}\n").unwrap();

    for (args, label) in [
        (vec!["index", "--status"], "index-status"),
        (vec!["lsp", "list"], "lsp-list"),
        (vec!["mcp", "status"], "mcp-status"),
        (vec!["plugin", "list"], "plugin-list"),
    ] {
        let out = Command::new(champ_bin())
            .args(&args)
            .current_dir(&ws)
            .env("CHAMP_HOME", &home)
            .env_remove("CHAMP_USE_TS_CLI")
            .env_remove("CHAMP_TS_CLI")
            .output()
            .unwrap_or_else(|e| panic!("spawn {label}: {e}"));
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !stderr.contains("champ-ts") && !stdout.contains("delegate to TypeScript"),
            "{label}: unexpected TS delegate hint\nstdout={stdout}\nstderr={stderr}"
        );
        assert!(
            out.status.success(),
            "{label}: exit={code:?} stderr={stderr} stdout={stdout}",
            code = out.status.code(),
        );
    }

    let _ = fs::remove_dir_all(&home);
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn index_rebuild_smoke_without_node_on_path() {
    let home = temp_dir("rebuild-home");
    let ws = temp_dir("rebuild-ws");
    fs::write(
        ws.join("lib.rs"),
        "pub fn hello() -> &'static str { \"hi\" }\n",
    )
    .unwrap();
    fs::create_dir_all(home.join(".champ")).unwrap();
    fs::write(
        home.join(".champ/config.yaml"),
        "tasks:\n  embedding:\n    model: mock-embed\n",
    )
    .unwrap();

    let out = Command::new(champ_bin())
        .args(["index", "--rebuild"])
        .current_dir(&ws)
        .env("CHAMP_HOME", &home)
        .env_remove("CHAMP_USE_TS_CLI")
        .env("PATH", "/usr/bin:/bin")
        .output()
        .expect("spawn index rebuild");

    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stderr.contains("champ-ts") && !stderr.contains("CHAMP_USE_TS_CLI"),
        "index rebuild must not mention TS fallback:\nstdout={stdout}\nstderr={stderr}"
    );
    // May fail without a live embedding endpoint; must still not delegate to champ-ts.
    if !out.status.success() {
        let combined = format!("{stdout}{stderr}");
        assert!(
            !combined.contains("node ") && !combined.contains("dist/cli.js"),
            "failed rebuild should not spawn TS CLI:\n{combined}"
        );
    }

    let _ = fs::remove_dir_all(&home);
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn champ_use_ts_cli_env_runs_native_without_node_delegate() {
    let home = temp_dir("ts-env-home");
    let ws = temp_dir("ts-env-ws");
    fs::write(ws.join("sample.rs"), "fn main() {}\n").unwrap();

    let out = Command::new(champ_bin())
        .args(["--version"])
        .current_dir(&ws)
        .env("CHAMP_HOME", &home)
        .env("CHAMP_USE_TS_CLI", "1")
        .env("CHAMP_TS_CLI", "/definitely/not/dist/cli.js")
        .output()
        .expect("spawn version");

    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "version should succeed natively: stderr={stderr} stdout={stdout}"
    );
    assert!(
        stderr.contains("CHAMP_USE_TS_CLI is no longer supported"),
        "expected deprecation notice, got stderr={stderr}"
    );
    assert!(
        !stdout.contains("dist/cli.js") && !stderr.contains("dist/cli.js"),
        "must not spawn TS bundle"
    );

    let _ = fs::remove_dir_all(&home);
    let _ = fs::remove_dir_all(&ws);
}
