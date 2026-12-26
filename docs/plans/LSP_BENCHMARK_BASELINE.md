# LSP Workspace Discovery Benchmark Baseline (`#649`)

| Field | Value |
|-------|-------|
| **Date** | 2026-12-26 |
| **Branch** | `feat/lsp-hardening-646-649` |
| **Environment** | Linux (debug profile, single-threaded test harness) |
| **Command** | `cargo test --manifest-path cli-rs/Cargo.toml --test lsp_lifecycle lsp_benchmark_workspace_discovery_scales -- --nocapture --test-threads=1` |

## Baseline Results

Synthetic Rust workspaces with nested `src/mod_N/file_M.rs` modules (50 files per module directory) and a root `Cargo.toml`:

| Workspace size | Server groups | Files discovered | Truncated | Discovery latency |
|----------------|---------------|------------------|-----------|-------------------|
| 10 files | 1 | 10 | 0 | 0.39 ms |
| 100 files | 1 | 100 | 0 | 2.08 ms |
| 1,000 files | 1 | 1,000 | 0 | 16.21 ms |

## Observations

- Discovery scales linearly (~16 µs/file in unoptimized debug builds).
- No premature caching or extra concurrency is warranted for filesystem discovery itself; future optimization focus should stay on real language-server cold-start and `didOpen` sync batching when measured against real `rust-analyzer` / `typescript-language-server` / `pyright` processes.
