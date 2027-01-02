//! Monorepo scale limits (50K+ files) and multi-process concurrency stress tests (#806).

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use champ_cli_rs::agent::tools::{build_repo_map_with_budget, TraversalBudget};
use champ_cli_rs::{audit_log, index_cmd, index_fts, review_cmd, session_log};

fn unique_temp_dir(prefix: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()))
}

#[test]
fn monorepo_50k_files_startup_repo_map_stays_within_latency_budget() {
    let ws = unique_temp_dir("champ-monorepo-50k");
    fs::create_dir_all(&ws).expect("create temp monorepo");

    // Materialize 50,000 files across 250 subdirectories (200 files per dir).
    // Include real symbol declarations in early directories so repo_map produces output.
    for d in 0..250usize {
        let dir = ws.join(format!("pkg_{d:03}"));
        fs::create_dir_all(&dir).expect("create subdir");
        for f in 0..200usize {
            let p = dir.join(format!("mod_{f:03}.rs"));
            let content = if d < 4 && f < 5 {
                format!("pub struct Service_{d}_{f} {{}}\npub fn run_{d}_{f}() {{}}\n")
            } else {
                String::from("pub const X: usize = 1;\n")
            };
            fs::write(p, content).expect("write synthetic file");
        }
    }

    let started = Instant::now();
    let budget = TraversalBudget::new(350, 3_000);
    let map = build_repo_map_with_budget(&ws, ".", 60, 1_500, &[], true, true, budget)
        .expect("repo_map succeeds on 50K tree");
    let elapsed = started.elapsed();

    // Must complete well under 2 seconds even on contended CI runners (budget itself is 350ms).
    assert!(
        elapsed < Duration::from_secs(2),
        "startup repo_map took too long on 50K tree: {elapsed:?}"
    );
    assert!(
        map.contains("Repository symbol map"),
        "expected valid repo map output, got:\n{map}"
    );
    assert!(
        map.contains("budget") || map.contains("Service_0_0"),
        "expected either budget truncation note or extracted symbols:\n{map}"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
#[ignore = "invoked as child process by multiprocess_concurrent_reviews_audit_checkpoints_and_index"]
fn multiprocess_stress_worker() {
    let ws = PathBuf::from(std::env::var("CHAMP_STRESS_WS").expect("CHAMP_STRESS_WS"));
    let home = PathBuf::from(std::env::var("CHAMP_STRESS_HOME").expect("CHAMP_STRESS_HOME"));
    let worker_id: usize = std::env::var("CHAMP_STRESS_WORKER_ID")
        .expect("CHAMP_STRESS_WORKER_ID")
        .parse()
        .expect("parse worker id");
    let iterations: usize = std::env::var("CHAMP_STRESS_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(6);

    std::env::set_var("CHAMP_HOME", &home);

    for i in 0..iterations {
        let edit = review_cmd::PendingEdit {
            path: format!("src/worker_{worker_id}.rs"),
            old_content: format!("// v{i}\n"),
            new_content: format!("// v{}\n", i + 1),
        };
        review_cmd::record_agent_edits(&ws, &[edit]).expect("locked review write");

        audit_log::record_tool(
            &ws,
            "edit_file",
            "ALLOW",
            "ok",
            Some(&format!("worker={worker_id} iter={i}")),
        );

        let cp_id = session_log::create_file_checkpoint(
            &ws,
            "shared-stress-session",
            &[format!("src/worker_{worker_id}.rs")],
        )
        .expect("locked checkpoint write");
        session_log::record_post_checkpoint_hashes(&ws, "shared-stress-session", &cp_id)
            .expect("locked checkpoint hash update");
    }

    // Also run concurrent FTS index rebuild under index advisory lock.
    index_cmd::rebuild_fts_only(&ws).expect("locked fts rebuild");
}

#[test]
fn multiprocess_concurrent_reviews_audit_checkpoints_and_index() {
    let ws = unique_temp_dir("champ-mp-stress-ws");
    let home = unique_temp_dir("champ-mp-stress-home");
    fs::create_dir_all(ws.join("src")).expect("create ws src");
    fs::create_dir_all(&home).expect("create home");

    let workers = 4usize;
    let iters_per_worker = 6usize;
    for w in 0..workers {
        fs::write(
            ws.join(format!("src/worker_{w}.rs")),
            format!("pub fn worker_symbol_{w}() -> usize {{ {w} }}\n"),
        )
        .expect("seed worker file");
    }

    let exe = std::env::current_exe().expect("current test binary path");
    let mut children = Vec::with_capacity(workers);
    for w in 0..workers {
        let child = Command::new(&exe)
            .arg("--ignored")
            .arg("--exact")
            .arg("multiprocess_stress_worker")
            .arg("--nocapture")
            .env("CHAMP_STRESS_WS", &ws)
            .env("CHAMP_STRESS_HOME", &home)
            .env("CHAMP_STRESS_WORKER_ID", w.to_string())
            .env("CHAMP_STRESS_ITERS", iters_per_worker.to_string())
            .spawn()
            .expect("spawn stress worker process");
        children.push(child);
    }

    for (w, mut child) in children.into_iter().enumerate() {
        let status = child.wait().expect("wait for worker");
        assert!(status.success(), "stress worker {w} failed: {status}");
    }

    let expected_total = workers * iters_per_worker;

    // 1. Verify reviews.json has all entries with zero lost updates.
    let reviews_raw = fs::read_to_string(ws.join(".champ/reviews.json")).expect("read reviews.json");
    let reviews_doc: serde_json::Value =
        serde_json::from_str(&reviews_raw).expect("valid reviews.json");
    let entries = reviews_doc["entries"].as_array().expect("entries array");
    assert_eq!(
        entries.len(),
        expected_total,
        "lost review updates under 4-process concurrency: got {}, expected {expected_total}",
        entries.len()
    );

    // 2. Verify audit.jsonl hash chain is completely intact with all entries.
    let audit_path = audit_log::canonical_audit_path(&ws);
    let audit_raw = fs::read_to_string(&audit_path).expect("read audit.jsonl");
    let audit_lines: Vec<&str> = audit_raw.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(
        audit_lines.len(),
        expected_total,
        "lost audit entries under 4-process concurrency"
    );
    audit_log::verify_hash_chain(&ws).expect("audit hash chain intact after 4-process stress");

    // 3. Verify checkpoints JSON has all entries with zero lost updates.
    let checkpoints =
        session_log::load_file_checkpoints(&ws, "shared-stress-session").expect("load checkpoints");
    assert_eq!(
        checkpoints.len(),
        expected_total,
        "lost checkpoints under 4-process concurrency: got {}, expected {expected_total}",
        checkpoints.len()
    );

    // 4. Verify FTS5 index is uncorrupted and searchable.
    let prev_home = std::env::var("CHAMP_HOME").ok();
    std::env::set_var("CHAMP_HOME", &home);
    let fts_path = index_fts::fts_db_path(&index_cmd::index_cache_path(&ws));
    let hits =
        index_fts::search_fts_index(&fts_path, &["worker_symbol_2".into()], 5).expect("search fts");
    assert!(!hits.is_empty(), "expected FTS hit for worker_symbol_2");
    if let Some(p) = prev_home {
        std::env::set_var("CHAMP_HOME", p);
    } else {
        std::env::remove_var("CHAMP_HOME");
    }

    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&home);
}
