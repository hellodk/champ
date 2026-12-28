//! Opt-in benchmark harness for real language server processes.
//!
//! Measures:
//! - cold-start + first diagnostics latency
//! - `lsp_definition` request latency
//! - `lsp_references` request latency
//! - server RSS memory (Linux `/proc`)
//! - cancellation latency via `CancelHandle`
//!
//! Run explicitly when a real language server (`rust-analyzer`,
//! `typescript-language-server`, or `pyright-langserver`) is installed:
//! ```sh
//! cargo test --manifest-path cli-rs/Cargo.toml --test lsp_real_bench \
//!   -- --ignored --nocapture --test-threads=1
//! ```

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use champ_cli_rs::cancel::CancelHandle;
use champ_cli_rs::lsp_manager::LspManager;
use serde_json::json;

fn probe_real_rust_analyzer() -> Option<String> {
    let out = Command::new("rust-analyzer").arg("--version").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn read_rss_kb_by_name(comm_substring: &str) -> Option<u64> {
    let proc_dir = fs::read_dir("/proc").ok()?;
    for entry in proc_dir.flatten() {
        let name = entry.file_name();
        let pid_str = name.to_string_lossy();
        if !pid_str.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let comm = fs::read_to_string(entry.path().join("comm")).unwrap_or_default();
        if !comm.trim().contains(comm_substring) {
            continue;
        }
        let status = fs::read_to_string(entry.path().join("status")).unwrap_or_default();
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                if let Some(kb) = rest.split_whitespace().next().and_then(|v| v.parse().ok()) {
                    return Some(kb);
                }
            }
        }
    }
    None
}

fn create_representative_rust_workspace() -> PathBuf {
    let ws = std::env::temp_dir().join(format!("champ-lsp-real-bench-{}", std::process::id()));
    let _ = fs::remove_dir_all(&ws);
    fs::create_dir_all(ws.join("src")).unwrap();
    fs::write(
        ws.join("Cargo.toml"),
        "[package]\nname = \"lsp_bench_ws\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        ws.join("src/math.rs"),
        "pub fn compute_sum(a: i32, b: i32) -> i32 {\n    a + b\n}\n",
    )
    .unwrap();
    fs::write(
        ws.join("src/lib.rs"),
        "pub mod math;\n\npub fn run() -> i32 {\n    let x = math::compute_sum(2, 3);\n    let y = math::compute_sum(x, 4);\n    y\n}\n",
    )
    .unwrap();
    ws
}

#[tokio::test]
#[ignore = "requires a real rust-analyzer binary on PATH (not a rustup stub)"]
async fn real_rust_analyzer_benchmark() {
    let Some(version) = probe_real_rust_analyzer() else {
        eprintln!(
            "lsp_real_bench: SKIPPED — real rust-analyzer binary is not available on PATH."
        );
        return;
    };

    let ws = create_representative_rust_workspace();
    let mgr = LspManager::new(&ws);

    let start = Instant::now();
    let diag_res = mgr
        .execute_tool_with_cancel(
            "lsp_diagnostics",
            &json!({ "path": "src/lib.rs" }),
            None,
        )
        .await;
    let first_diag_ms = start.elapsed().as_millis();
    eprintln!(
        "lsp_real_bench server=\"rust-analyzer\" version=\"{version}\" first_diagnostics_ms={first_diag_ms} ok={}",
        diag_res.is_ok()
    );

    let def_start = Instant::now();
    let def_res = mgr
        .execute_tool_with_cancel(
            "lsp_definition",
            &json!({ "path": "src/lib.rs", "line": 4, "character": 19 }),
            None,
        )
        .await;
    let def_ms = def_start.elapsed().as_millis();
    eprintln!(
        "lsp_real_bench metric=definition_ms value={def_ms} ok={}",
        def_res.is_ok()
    );

    let refs_start = Instant::now();
    let refs_res = mgr
        .execute_tool_with_cancel(
            "lsp_references",
            &json!({ "path": "src/math.rs", "line": 1, "character": 8 }),
            None,
        )
        .await;
    let refs_ms = refs_start.elapsed().as_millis();
    eprintln!(
        "lsp_real_bench metric=references_ms value={refs_ms} ok={}",
        refs_res.is_ok()
    );

    if let Some(rss_kb) = read_rss_kb_by_name("rust-analyzer") {
        eprintln!("lsp_real_bench metric=rss_kb value={rss_kb}");
    } else {
        eprintln!("lsp_real_bench metric=rss_kb value=unavailable");
    }

    // Cancellation latency check
    let cancel = CancelHandle::new();
    let cancel_clone = cancel.clone();
    let cancel_start = Instant::now();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(25)).await;
        cancel_clone.cancel();
    });
    let cancel_res = mgr
        .execute_tool_with_cancel(
            "lsp_references",
            &json!({ "path": "src/math.rs", "line": 1, "character": 8 }),
            Some(&cancel),
        )
        .await;
    let cancel_elapsed_ms = cancel_start.elapsed().as_millis();
    eprintln!(
        "lsp_real_bench metric=cancel_elapsed_ms value={cancel_elapsed_ms} cancelled={}",
        cancel_res.is_err()
    );

    mgr.shutdown().await;
    let _ = fs::remove_dir_all(&ws);
}
