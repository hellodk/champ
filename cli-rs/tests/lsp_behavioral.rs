//! Headless LSP behavioral integration tests.
//!
//! Verifies tool contract surface, language ID mapping, project root resolution,
//! server configuration loading, and `champ lsp status|list|doctor` CLI behavior.

use std::fs;

use champ_cli_rs::lsp_manager::{
    default_lsp_servers, find_project_root, language_id_for_path, load_lsp_config,
    pick_server_for_path, run_lsp_cli, LspManager,
};

#[test]
fn lsp_tool_specs_and_language_mapping_are_complete() {
    let specs = LspManager::tool_specs();
    assert!(!specs.is_empty(), "LSP tool specs should be non-empty");
    for spec in &specs {
        let name = spec["function"]["name"].as_str().unwrap_or("");
        assert!(LspManager::is_lsp_tool(name), "unexpected LSP tool: {name}");
    }

    assert_eq!(language_id_for_path("src/main.rs"), "rust");
    assert_eq!(language_id_for_path("app/index.ts"), "typescript");
    assert_eq!(language_id_for_path("pkg/server.go"), "go");
    assert_eq!(language_id_for_path("scripts/check.py"), "python");
}

#[test]
fn lsp_server_selection_and_project_root_discovery() {
    let ws = std::env::temp_dir().join(format!("champ-lsp-beh-{}", std::process::id()));
    let _ = fs::remove_dir_all(&ws);
    let crate_dir = ws.join("crates/core/src");
    fs::create_dir_all(&crate_dir).unwrap();
    fs::write(
        ws.join("crates/core/Cargo.toml"),
        "[package]\nname=\"core\"\n",
    )
    .unwrap();
    let rs_file = crate_dir.join("lib.rs");
    fs::write(&rs_file, "pub fn answer() -> u32 { 42 }\n").unwrap();

    let servers = default_lsp_servers();
    let rust_srv = pick_server_for_path(&servers, "crates/core/src/lib.rs")
        .expect("rust-analyzer should match .rs files");
    assert_eq!(rust_srv.id, "rust");

    let root = find_project_root(&ws, &rs_file, &rust_srv.root_patterns);
    let expected = ws
        .join("crates/core")
        .canonicalize()
        .unwrap_or_else(|_| ws.join("crates/core"));
    assert_eq!(root, expected);

    let loaded = load_lsp_config(&ws);
    assert!(!loaded.is_empty());

    let (code, out, _err) = run_lsp_cli(&ws, &["list".to_string()]);
    assert_eq!(code, 0);
    assert!(out.contains("rust"));

    let _ = fs::remove_dir_all(&ws);
}
