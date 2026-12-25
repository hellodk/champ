# Rust CLI — post–Phase 4 implementation plan

**Created:** 2026-12-18  
**Context:** [DEPRECATE_TS_CLI.md](../DEPRECATE_TS_CLI.md) Phases 0–4 are implemented on branch `feat/rust-phase2` ([PR #397](https://github.com/hellodk/champ/pull/397)). This document captures **remaining work** to reach the north star discussed in that thread: **one primary `champ` static binary for headless daily dev, no Node/npm/pnpm on PATH**, with TypeScript retained only where explicitly scoped (Ink TUI tail, VS Code extension bundle, optional `champ-ts`).

**Related:** [RUST_CLI_USAGE.md](../RUST_CLI_USAGE.md), [CODING_INTELLIGENCE_PLATFORM_PLAN.md](CODING_INTELLIGENCE_PLATFORM_PLAN.md), [RELEASING.md](../RELEASING.md).

---

## 1. North star & definition of done

| Criterion | Target | Today |
|-----------|--------|--------|
| Default install | `curl …/install.sh` → Rust `champ` only | **Done** (optional `CHAMP_INSTALL_TS=1`) |
| Headless agent loop | Native tools, MCP, RPC, policy, audit, team run | **Done** |
| Retrieval & integrations | `codebase_search`, Jira/Confluence when env configured | **Done** (`cli-rs/src/index_search.rs`, `agent/integrations.rs`) |
| Index **mutate** | Rebuild/watch without Node | **Gap** — delegate to `champ-ts` |
| LSP-shaped tools headless | definition/references/diagnostics pool | **Implemented in Rust** (`cli-rs/src/lsp_manager.rs`); platform coverage remains tracked separately |
| Interactive UX | Production TUI | **Preview** — ratatui; Ink on `champ-ts` |
| Release artifacts | Static binary per supported OS/arch | **Partial** — linux gnu + macOS arm64 |
| CI green on merge | Full matrix including Windows | **Gap** — failures on PR #397 at last check |

**Extension direction (2026-12-24 — proposed):** [DECISION_MAXIMUM_RUST.md](DECISION_MAXIMUM_RUST.md) — maximize Rust for the **agent runtime** inside the VSIX (bundled `champ` + RPC); keep a **thin** TypeScript extension host and JS webview. Pending joint review before implementation defaults change.

**Explicit non-goals:**

- Pure-Rust VS Code extension with zero Node entrypoint (platform constraint).
- Rust-native webview UI (Preact/HTML remains).
- Parity-testing every Ink screen in ratatui before any Ink removal.

---

## 2. Immediate gate — merge PR #397

**Owner:** whoever merges `feat/rust-phase2` → `master`  
**Blocking:** required checks in `.github/workflows/ci.yml`.

### 2.1 CI failures to triage (2026-12-17 snapshot)

| Check | Platform | Action |
|-------|----------|--------|
| Unit Tests | `windows-latest` | Reproduce locally or via `gh run view`; likely packaging/`champ-ts` bin rename or path assertions — fix tests or product wiring. |
| E2E Tests | `windows-latest` | Same; confirm global install scripts and CLI harness use `champ-ts` where Node stack is required. |
| Supply Chain | `ubuntu-latest` | `pnpm audit --audit-level=critical` — bump vulnerable deps or document accepted risk per [IMPLEMENTATION_PLAN.md](../IMPLEMENTATION_PLAN.md) process. |

### 2.2 Merge checklist

- [ ] All required CI jobs green on PR #397.
- [ ] Mark draft PR **Ready for review**; obtain review.
- [ ] Update PR test plan: check “GitHub CI on this branch”.
- [ ] Merge to `master`; verify **Rust CLI** job on default branch.
- [ ] Smoke: `install.sh` against latest release tag (or nightly asset) on Linux + macOS.

**Acceptance:** `master` passes CI; README quickstart matches Rust-first install.

---

## 3. Workstream A — Native index rebuild & watch

**Problem:** `champ index --rebuild` and `--watch` still route to `champ-ts` (`cli-rs/src/main.rs`). Users who install Rust-only cannot refresh embeddings or watch the tree.

**Reference implementation:** `src/indexing/` (TS): manifest, chunking, embedding client, vector store format (already **read** in Rust).

### A.1 Tasks

| # | Task | Files / notes | Est. |
|---|------|----------------|------|
| A.1.1 | Port ignore rules + file walk parity | Mirror `src/indexing/` ignore globs; reuse existing `index_cmd` workspace roots | 3–5 d |
| A.1.2 | Chunking | Either subprocess-free Rust chunker (minimal) or port AST chunk metadata needed for `.idx` v1 | 1–2 w |
| A.1.3 | Embedding HTTP client | Ollama + OpenAI-compatible `/v1/embeddings`; read provider from `~/.champ/providers.json` (same as agent LLM) | 3–5 d |
| A.1.4 | Write vector cache + manifest | Match TS on-disk layout (`index_search.rs` already deserializes) | 3–5 d |
| A.1.5 | `champ index --rebuild` | Wire `ParseResult::Index` flags; remove TS delegate for rebuild | 2 d |
| A.1.6 | `champ index --watch` | `notify` crate debounce + incremental re-embed changed files | 1 w |
| A.1.7 | Tests | Golden fixtures under `test/fixtures/index/`; `cargo test` + vitest doc parity | 3 d |

### A.2 Acceptance criteria

- [ ] Fresh clone, Rust-only PATH: `champ index --rebuild` produces searchable index; `champ` agent `codebase_search` returns hits.
- [ ] `champ index --watch` updates manifest after file save (integration test with temp dir).
- [ ] No call to `champ-ts` for index lifecycle when Rust path is used.
- [ ] CI: extend **Rust CLI** job or add `index-rebuild` integration test (hermetic `CHAMP_HOME`).

### A.3 Gate

Ship in **one PR** after A.1.4 passes fixtures; watch (A.1.6) may follow in a second PR.

---

## 4. Workstream B — Headless LSP in Rust

**Problem:** Live language truth (go-to-definition, references, diagnostics) is unavailable in the native agent loop. TS headless pool: `.champ/lsp.yaml`, `src/lsp/` JSON-RPC pool.

**Strategy:** Do not replace hybrid retrieval; **add** LSP tools per [CODING_INTELLIGENCE_PLATFORM_PLAN.md](CODING_INTELLIGENCE_PLATFORM_PLAN.md) §A.

### B.1 Phases

| Phase | Deliverable | Rust location | Depends on |
|-------|-------------|---------------|------------|
| B.0 | Tool contracts + prompt guidance | Port metadata from `src/lsp/tool-contracts.ts` → `cli-rs/src/lsp/contracts.rs` | — |
| B.1 | Config loader | Parse `.champ/lsp.yaml` (servers, roots, initialization) | B.0 |
| B.2 | JSON-RPC pool | Spawn stdio language servers; request IDs; shutdown | B.1 |
| B.3 | Agent tools | `lsp_definition`, `lsp_references`, `lsp_diagnostics`, `wait_for_diagnostics` | B.2 |
| B.4 | Policy + audit | Path/root allowlists; log LSP tool calls in `audit_log.rs` | B.3 |
| B.5 | Parity tests | Compare TS headless pool vs Rust on fixture workspace (typescript sample) | B.3 |

### B.2 Acceptance criteria

- [ ] With default TS LSP server entry, `champ "find definition of foo in src/..."` uses `lsp_definition` successfully in CI fixture.
- [ ] Diagnostics tool returns structured errors after intentional type error in fixture file.
- [ ] Documented in [TOOLS_REFERENCE.md](../TOOLS_REFERENCE.md) and [DEPRECATE_TS_CLI.md](../DEPRECATE_TS_CLI.md) capability table (Rust = Yes).

### B.3 Risks

- Long-lived LSP processes on Windows (stdio encoding, path separators).
- Server download not bundled — document prerequisite binaries (same as TS path).

**Est.:** 3–5 weeks engineering + 1 week hardening.

---

## 5. Workstream C — Provider wizard & onboarding (Rust)

**Problem:** Full interactive provider onboarding (multi-step wizard, discovery UX) remains on `champ-ts`.

### C.1 Tasks

| # | Task | Acceptance |
|---|------|------------|
| C.1.1 | Audit TS wizard flows in `src/cli/` / TUI settings | Inventory screens → CLI flags or interactive prompts |
| C.1.2 | `champ setup` enhancements | Non-interactive defaults preserved; interactive path covers Ollama + one cloud endpoint |
| C.1.3 | `champ provider add` interactive | Prompt for URL, model id, API key env hint (no secret echo) |
| C.1.4 | Doctor diagnostics | Already partial — extend with embedding endpoint check when index rebuild lands (A) |

**Est.:** 1–2 weeks after index/embed client exists.

---

## 6. Workstream D — Rust TUI vs Ink (`champ-ts`)

**Problem:** Phase 4 shipped **preview** ratatui (`cli-rs/src/tui_app.rs`). Production Tasks/Settings/Models parity lives in Ink.

### D.1 Approach

1. **Inventory** — Map Ink screens (`src/tui/screens/`) to ratatui widgets; mark P0 for daily dev (chat, approvals, session list).
2. **Incremental** — Keep `CHAMP_DISABLE_RUST_TUI=1` + `champ-ts` until screen-by-screen parity sign-off.
3. **Shared behavior** — Reuse RPC/JSONL event shapes so one integration test drives both TUIs where possible.

### D.2 Acceptance (per screen)

| Screen | P0? | Rust parity criterion |
|--------|-----|------------------------|
| Chat + tool cards | Yes | Tool start/end, approval modal, Ctrl+C abort |
| Sessions | Yes | List/resume/delete |
| Settings (behavior) | Medium | Read/write `config.yaml` keys documented in CONFIG.md |
| Tasks / team | Medium | Surface `team run` status (read-only first) |
| MCP / LSP config | Low | Stay on `champ-ts` until B/C stable |

**Est.:** 6–10 weeks for P0+P1 screens (parallel with B).

---

## 7. Workstream E — Release & distribution

### E.1 Expand `rust-binaries` matrix (`.github/workflows/release.yml`)

| Target | Runner | Priority |
|--------|--------|----------|
| `x86_64-pc-windows-msvc` | `windows-latest` | **P0** (Windows devs, CI parity) |
| `aarch64-unknown-linux-gnu` | `ubuntu-latest` cross or dedicated | P1 |
| `x86_64-apple-darwin` | `macos-latest` | P1 |
| `aarch64-apple-darwin` | — | **Done** |

Update `install.sh` / `scripts/install.sh` `champ_detect_target()` for each new triple.

### E.2 Installer & docs

- [ ] Document checksum verification (already ship `.sha256`).
- [ ] README platform table: Rust binary vs `champ-ts` vs VSIX.
- [ ] Optional: Homebrew formula / scoop manifest (out of repo or separate repo).

### E.3 Acceptance

- [ ] GitHub Release attaches all P0 targets for tag `vX.Y.Z`.
- [ ] Windows user can install Rust `champ` without Node and run `champ doctor`.

---

## 8. Workstream F — Agentic day-to-day depth

Items requested in the archived conversation (Jira, Confluence, architecture, search). **Baseline is done** in Rust; deepen quality and discoverability.

| # | Enhancement | Work |
|---|-------------|------|
| F.1 | Architecture tool | Ensure `architecture_overview` / docs tools read `docs/ARCHITECTURE.md` + repo `AGENTS.md` / skills; test in `cli-rs` |
| F.2 | Atlassian hardening | SSO/error messages; rate limits; optional MCP Atlassian server instead of bespoke HTTP |
| F.3 | Search ranking | Tune `codebase_search` blend (vector vs keyword); expose `--explain` debug flag |
| F.4 | Skills + MCP together | Document pattern: corp gateway MCP for Confluence/Jira with Rust `McpHub` |
| F.5 | System prompt | Align Rust agent system text with TS `SystemPromptBuilder` sections (LSP guidance when B ships) |

**Est.:** ongoing; 1–2 week sprint for F.1–F.3.

---

## 9. Workstream G — VS Code extension (converge on Rust agent)

Linked to **W-RUST-EXT** in [TS_SUNSET_UX_README_PLAN.md](TS_SUNSET_UX_README_PLAN.md) and [DECISION_MAXIMUM_RUST.md](DECISION_MAXIMUM_RUST.md).

| # | Task | Notes |
|---|------|--------|
| G.1 | RPC contract + versioning | `cli-rs/src/rpc.rs`; consumer: extension RPC client |
| G.2 | Bundle release `champ` per OS/arch in VSIX | Reuse `rust-binaries` artifacts |
| G.3 | Extension turn execution → `champ --rpc` | Behind `champ.experimental.rustAgent`, then default |
| G.4 | Delete duplicate TS agent loop when parity green | Keep glue: webview, Chat API, diffs, secrets |

**Prerequisite:** CLI north star stable on Linux/macOS/Windows (index/LSP gaps in §3–5 as needed for IDE parity).

**Motivation:** single native runtime for speed/efficiency; one place to fix agent behavior (`cli-rs/`).

---

## 10. Suggested timeline (sequenced)

```mermaid
gantt
    title Rust CLI post–Phase 4 (indicative)
    dateFormat YYYY-MM-DD
    section Gate
    PR397 CI + merge           :g1, 2026-12-18, 7d
    section Core gaps
    Index rebuild/watch (A)    :a1, after g1, 21d
    Windows release binary (E) :e1, after g1, 10d
    Headless LSP (B)           :b1, after g1, 35d
    section UX tail
    Provider wizard (C)        :c1, after a1, 14d
    Ratatui P0 screens (D)     :d1, after g1, 45d
```

Parallelize **E (Windows binary)** with **A**; start **B** early with B.0–B.2 while **A** finishes.

---

## 11. Verification commands (standing)

| Layer | Command |
|-------|---------|
| Rust unit/integration | `cd cli-rs && cargo test -- --test-threads=1` |
| TS unit (parity/docs) | `pnpm run build:webview && pnpm run test:unit` |
| Local full gate | `./scripts/local-ci.sh` (or project-pre-push hook) |
| Install smoke | `CHAMP_INSTALL_TS=0 ./install.sh` then `champ --version && champ doctor` |

---

## 12. Ownership (update as teams assign)

| Workstream | Primary tree | Escalation |
|------------|--------------|------------|
| A Index | `cli-rs/src/index_*.rs` | Index format TS owner |
| B LSP | `cli-rs/src/lsp/` (new) | `src/lsp/` maintainers |
| C Provider | `cli-rs/src/provider*.rs` | Config/settings registry |
| D TUI | `cli-rs/src/tui_app.rs` | `src/tui/` UX |
| E Release | `.github/workflows/release.yml`, `install.sh` | Release manager |
| F Agentic | `cli-rs/src/agent/` | Product |

---

## 13. Archive note

When closing the conversation that produced this plan:

1. Use this file as the **single backlog** for post–Phase 4 Rust CLI work.
2. Mark phases in [DEPRECATE_TS_CLI.md](../DEPRECATE_TS_CLI.md) as historical; link here for “what’s next”.
3. Open GitHub issues per workstream (A–G) and link them in section headers as they are created.
