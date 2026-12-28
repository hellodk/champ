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

## Real-Server Benchmark Harness (`cli-rs/tests/lsp_real_bench.rs`)

An opt-in benchmark harness measures real language-server cold-start + first diagnostics, `definition` latency, `references` latency, Linux `/proc` RSS memory, and cancellation latency on a representative workspace:

```sh
cargo test --manifest-path cli-rs/Cargo.toml --test lsp_real_bench \
  -- --ignored --nocapture --test-threads=1
```

**Current host status (2026-12-28):** real-server measurements have **not** been recorded in this environment because `rust-analyzer` resolves only to the rustup proxy stub (`Unknown binary 'rust-analyzer' in official toolchain 'stable-x86_64-unknown-linux-gnu'`), and `typescript-language-server` / `pyright` / `pylsp` are not installed. Install a real server binary (e.g., `rustup component add rust-analyzer`) and run the command above to populate baseline rows below:

| Server | Workspace | First diagnostics | Definition | References | RSS | Cancel latency |
|--------|-----------|-------------------|------------|------------|-----|----------------|
| `rust-analyzer` | Representative Rust crate | _pending_ | _pending_ | _pending_ | _pending_ | _pending_ |
