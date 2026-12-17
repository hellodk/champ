# Coding intelligence & platform gap plan

Product plan for **LSP-native intelligence**, **terminal execution**, **extensibility**, and **distribution**. Grounded in the current Champ codebase (Dec 2026).

## Status (living)

| Track | Phase | Status | Artifact |
|-------|--------|--------|----------|
| LSP | **A0** tool contract | **Done** | `src/lsp/tool-contracts.ts`, `test/unit/lsp/tool-contracts.test.ts` |
| LSP | A1 VS Code adapter | **Done** | `src/lsp/vscode-lsp-tools.ts` (extension registry) |
| LSP | A2 headless pool | **Shipped (initial)** | `.champ/lsp.yaml` + default TS/py |
| Terminal | B1 background jobs | **Shipped** | `.champ/jobs/` persistence |
| LSP | A3 `wait_for_diagnostics` | **Shipped** | VS Code + headless; TUI post-edit notice |
| Terminal | B2 TUI shell jobs | **Shipped** | Tasks panel lists `.champ/jobs/` |
| Docs | D1 packaging matrix | **Shipped** | `README.md` platform table |
| Extensibility | C1 integration matrix | **Done** | `docs/ARCHITECTURE.md` + table in [C.1](#c1-current-assets) |
| TUI copy | Mode/tab labels | **Done** | primary tab **Tasks** (not “Agents”); default mode badge **Auto** |

**A0 output:** five read-only `lsp_*` tool metadata entries plus `LSP_VS_RETRIEVAL_GUIDANCE` for system-prompt injection in A1.

---

## Gap matrix (today)

| Capability | Champ today | Gap vs “LSP-native agent” |
|------------|-------------|---------------------------|
| **Definition / references / rename** | Not exposed as agent tools. VS Code extension can use editor APIs indirectly; CLI has no LSP client. | **Large** — retrieval ≠ navigation |
| **Live diagnostics** | Extension: `vscode.languages.getDiagnostics` in `AutoFixService` only. Not a general `get_diagnostics` tool for the agent loop in CLI/TUI. | **Medium** in IDE, **Large** headless |
| **Workspace symbols** | `@Symbols` via `executeWorkspaceSymbolProvider` in extension; indexed **symbol names** in hybrid retrieval, not LSP symbol graph. | **Medium** |
| **Semantic codebase search** | `codebase_search` + `grep_search` + AST chunking (`src/indexing/`, `hybrid-retrieval`). | **Strength** — different axis than LSP |
| **Long-running shell jobs** | `run_terminal_cmd` with timeout (default 30s), `ExecutionBackend`, sandboxes. No first-class job registry (list/kill/logs). | **Medium** |
| **Background work** | TUI task queue + `background` turns (`src/tui/tasks.ts`, **Tasks** screen). Not OS process job control. | **Small** for queued turns, **Medium** for shells |
| **Fine-grained edits** | `edit_file` / create / delete; checkpoints; no `multiedit`-style batched diff tool in registry. | **Small–Medium** |
| **MCP** | stdio + SSE + HTTP (`src/mcp/mcp-client.ts`); TUI MCP screen; merged into tool surface in CLI. | **Comparable** (transport breadth varies by product) |
| **LSP servers** | None managed by Champ CLI; relies on VS Code language extensions when in IDE. | **Large** headless |
| **Skills** | Built-in + workspace skills, `/name`, allowedTools scoping. | **Comparable** |
| **Hooks** | `PreToolUse` / `PostToolUse` JSON on stdin; deny exit code 2 (`src/hooks/runner.ts`). No rich I/O schema docs in-product. | **Small** (narrower than full hook platforms) |
| **Event channels** | JSONL CLI mode, extension webview messages, optional `ChampServer` HTTP. No universal “agent event bus” in TUI. | **Medium** |
| **Distribution** | Signed release tarball + `install.sh`, git-clone install, `pnpm` global, VSIX. CI on linux/macos/windows. No Homebrew/npm global first-class formula documented. Node 20+ required. | **Medium** |

**Principle:** Indexed retrieval answers “where might this live?” LSP answers “what does the compiler/language server believe **right now**?” Champ should keep hybrid retrieval and **add** LSP-shaped tools where live truth matters (diagnostics, go-to-def, references, prepare-refactor).

---

## A. LSP-native coding intelligence

### A.1 Current assets (do not replace)

- **Hybrid retrieval** (`src/retrieval/`, `codebase_search`).
- **Polyglot chunking** with declaration names (`src/indexing/chunking-service.ts`).
- **Repo map** outline in system context (`repo-map-builder`).
- **Extension-only LSP consumption**: diagnostics for auto-fix, workspace symbols for `@Symbols`, inline completion provider.

### A.2 Target architecture

```text
                    ┌─────────────────────────────────────┐
                    │           Agent / ToolRegistry         │
                    └──────────────┬──────────────────────────┘
                                   │
          ┌────────────────────────┼────────────────────────┐
          ▼                        ▼                        ▼
   codebase_search          lsp_* tools (new)        grep / read_file
   (index, stale-tolerant)  (live LSP, authoritative)  (filesystem)
          │                        │
          │                        ▼
          │              ┌──────────────────┐
          │              │  LspSessionPool  │
          │              │  (per workspace, │
          │              │   per server id) │
          │              └────────┬─────────┘
          │         IDE path      │        Headless path
          │    vscode.execute*    │    spawn lang servers
          │    (thin adapter)     │    (jsonrpc over stdio)
          └────────────────────────┴────────────────────────
```

### A.3 Phased delivery

| Phase | Scope | Host | Effort |
|-------|--------|------|--------|
| **A0 — Tool contract** | Define `lsp_diagnostics`, `lsp_definition`, `lsp_references`, `lsp_document_symbols`, `lsp_workspace_symbols` schemas; document vs `codebase_search`. | **Shipped** (`src/lsp/tool-contracts.ts`) | — |
| **A1 — VS Code adapter** | Implement tools by delegating to `vscode.executeDefinitionProvider`, `executeReferenceProvider`, `executeDocumentSymbolProvider`, `getDiagnostics`. Wired in `extension.ts`. | **Shipped** | — |
| **A2 — Headless LSP pool** | `src/lsp/`: spawn configured servers from `.champ/lsp.json` (or reuse MCP-style config); JSON-RPC client; workspace folders; shutdown on idle. Start with **TypeScript** (`typescript-language-server` or `vtsls`) + **Python** (`pyright-langserver`). | **Shipped (initial)** | CLI + TUI |
| **A3 — Diagnostics-driven loop** | After `edit_file`, optional tool `wait_for_diagnostics` + surface in activity tree; integrate with existing checkpoint/review flow (not only `AutoFixService`). | **Shipped (core)** — tool + TUI notice after edits; deeper checkpoint coupling later | Extension + CLI |
| **A4 — Quality** | Cancellation, progress, pull vs push diagnostics; capability negotiation; per-language feature flags; fuzz tests with fixture workspaces. | Both | ongoing |

### A.4 Config sketch (headless)

```yaml
# .champ/lsp.yaml (illustrative)
servers:
  typescript:
    command: typescript-language-server
    args: ["--stdio"]
    rootPatterns: ["tsconfig.json", "package.json"]
  python:
    command: pyright-langserver
    args: ["--stdio"]
```

### A.5 Non-goals (initially)

- Full LSP client in the extension host replacing VS Code’s own language extensions.
- Rename/refactoring as agent tools until definition/references are stable.
- Replacing `codebase_search` with LSP workspace symbol search.

### A.6 Success metrics

- Agent completes “go to definition of X and show references” in CLI without grep-only heuristics.
- Post-edit diagnostic count available within one tool round-trip (p95 &lt; 3s on medium TS repo).
- Documented decision tree: **when to call `codebase_search` vs `lsp_*`**.

---

## B. Terminal execution maturity

### B.1 Current assets

- `run_terminal_cmd` + `CommandSandbox` / `AdvancedCommandSandbox` / `ExecutionBackend` (`src/safety/`).
- Policy engine for shell patterns.
- `terminal-output-buffer` for streaming capture.
- TUI: abort turn (`runtime.abort`), queued prompts, **background agent tasks** (not shell jobs).

### B.2 Gaps

- No **job table**: `jobs`, attach, tail stdout, kill by id.
- Default **30s timeout** hostile to dev servers / test watchers.
- Limited **structured exit** (tests already parsed for some tools; not unified job lifecycle).

### B.3 Phased delivery

| Phase | Deliverable |
|-------|-------------|
| **B1 — Long-running mode** | **Shipped.** `run_terminal_cmd` fields: `background: true`, `jobId`, `detach`; persist job metadata under `.champ/jobs/`; tools `list_terminal_jobs`, `read_terminal_job`, `kill_terminal_job`. |
| **B2 — TUI integration** | **Shipped.** **Tasks** screen lists `.champ/jobs/` shell jobs (kill with `X`) alongside queued turns. |
| **B3 — Containment presets** | Profiles: `ci` (short timeout), `dev` (long/background allowed), `readonly` (no shell). Align with permission profiles. |
| **B4 — Diagnostics coupling** | **Shipped (hint).** Background test jobs set `followUpHint` → `read_terminal_job` suggests `wait_for_diagnostics` / `lsp_diagnostics`. |

### B.4 Success metrics

- `npm test -- --watch` pattern documented and supported via background job + `read_terminal_job`.
- Zero orphaned processes after TUI exit (integration test).

---

## C. Extensibility

### C.1 Current assets

| Mechanism | Location | Notes |
|-----------|----------|--------|
| MCP | `src/mcp/` | stdio, SSE, HTTP; URL guard; safe env |
| Skills | `src/skills/`, CLI `/skills` | Workspace + built-in |
| Hooks | `src/hooks/` | Pre/Post tool, deny via exit 2 |
| Providers | `src/providers/` | Registry, smart router, credentials |
| Tools | `src/tools/registry.ts` | Approval gates, headless subset |
| Rules | `.champ/rules/` | Injected into system prompt |

#### Integration matrix (C1 — when to use which)

| Need | Prefer | Avoid |
|------|--------|--------|
| Natural-language “where is X implemented?” | `codebase_search`, `grep_search` | LSP alone on unopened files in headless |
| Go to definition / find references | `lsp_definition`, `lsp_references` (A1+) | Regex-only jump-to-guess |
| Post-edit type errors | `lsp_diagnostics` | Re-index-only semantic search |
| External APIs, DBs, issue trackers | MCP servers | Custom shell curls without policy |
| Repeatable org workflows | Skills + rules | One-off giant prompts |
| Block dangerous commands | Hooks + permission profiles | Trusting model refusals |
| Live language truth in VS Code | LSP tools via `vscode.execute*` (A1) | Spawning duplicate language servers in IDE |
| Headless CI / TUI without VS Code | A2 LSP pool or MCP-wrapped LSP (C5) | Assuming workspace symbols index == compiler |

### C.2 Gaps

- **LSP** not in the integration catalog (see A).
- Hooks: no **output modification** contract (only block); no hook UI in TUI.
- **Real-time events**: JSONL for automation; extension webview; no single subscribe API for TUI third parties.
- **Multiedit / patch bundles**: single-file `edit_file` bias; large refactors need many round-trips.

### C.3 Phased delivery

| Phase | Deliverable |
|-------|-------------|
| **C1 — Integration matrix doc** | **Done.** Matrix in `docs/ARCHITECTURE.md`; link from `USER_GUIDE.md`; `LSP_VS_RETRIEVAL_GUIDANCE` in system prompt. |
| **C2 — Hook contracts v2** | Optional `PostToolUse` stdout JSON to append context; version field in `hooks.json`; examples. |
| **C3 — `apply_patch` tool** | Unified diff or structured edits array; one approval surface; ties to Review screen. |
| **C4 — Event export** | `champ --json` parity for tool/LSP/job events; optional Unix socket or SSE for local dashboards. |
| **C5 — MCP ↔ LSP** | Evaluate shipping/reference MCP servers that wrap LSP before building full native pool (faster time-to-value). |

---

## D. Distribution and portability

### D.1 Current assets

- **install.sh** + signed release tarball; **install-from-git.sh** for restricted networks.
- **pnpm** global install; slim npm pack (esbuild bundle).
- **CI**: `ubuntu-latest`, `macos-latest`, `windows-latest` (unit/integration).
- **SEA** evaluated in `docs/ARCHITECTURE.md`; not default (binary size).
- **Windows**: `ExecutionBackend` powershell/cmd fallback (per IMPLEMENTATION_PLAN).

### D.2 Gaps

- No **Homebrew** tap / **winget** / **npm** `@scope/champ` publish as primary docs path.
- **BSD** / niche arch untested.
- Node 20+ prerequisite friction vs single-binary CLIs.

### D.3 Phased delivery

| Phase | Deliverable |
|-------|-------------|
| **D1 — Packaging matrix** | **Shipped.** README table: Linux (glibc/musl), macOS (arm64/x64), Windows, WSL; Node version. |
| **D2 — Homebrew formula** | Third-party or official tap building from release tarball + SHA verification (mirror install.sh logic). |
| **D3 — npm optional** | `npx champ` thin wrapper documenting Node requirement; or optional SEA artifact per platform on Releases. |
| **D4 — Windows installer** | Document VSIX + `champ` on PATH via `install.ps1`; smoke test in CI. |
| **D5 — musl / Alpine** | CI job or documented Docker-only path for Alpine users. |

---

## Recommended sequencing (12-month horizon)

```text
Q1  A0 + A1 (IDE LSP tools)     B1 (background shell jobs)     C1 (docs)
Q2  A2 (headless LSP TS/py)     B2 (TUI jobs)                  C3 (apply_patch)
Q3  A3 + B4 (diagnostics loop)  D1 + D2 (distribution)          C4 (events)
Q4  A4 (hardening)              D3/D4                           C5 (MCP-LSP eval)
```

**Quick wins (4–6 weeks):**

1. **A1** — LSP tools in VS Code only (highest value, lowest spawn complexity).
2. **B1** — Background terminal jobs in CLI.
3. **C1** — Promote integration matrix; inject `LSP_VS_RETRIEVAL_GUIDANCE` into tool/registry docs.
4. **D1** — Portability matrix in README.

---

## Risks

| Risk | Mitigation |
|------|------------|
| LSP spawn fragility headless | Start with 2 languages; config-driven; graceful degrade to `codebase_search`. |
| Duplicate LSP in VS Code | Extension path uses VS Code APIs only; no second server in IDE. |
| Job/process leaks | Central `JobSupervisor` with shutdown hooks; tests with process groups. |
| Scope creep vs external product checklists | Ship thin tools with clear contracts; measure agent task success, not feature parity for its own sake. |

---

## Shipped in PR #374 (checkpoint)

1. TUI **Tasks** chrome, **Auto** mode badge, **Behavior** settings label.
2. LSP A0–A2 + `wait_for_diagnostics` (initial A3).
3. B1 background terminal jobs + job tools.
4. C1 integration matrix in `docs/ARCHITECTURE.md` + `USER_GUIDE.md` link; `LSP_VS_RETRIEVAL_GUIDANCE` in `SystemPromptBuilder`.

## Related docs

- `docs/ARCHITECTURE.md` — indexing, safety, CLI packaging.
- `docs/USER_GUIDE.md` — install paths, permissions, index watch.
- TUI UX refresh: `docs/TUI_UX_REFRESH.md` (presentation; orthogonal to LSP).
- LSP contracts: `src/lsp/tool-contracts.ts`.

## Open product decisions

1. **Headless LSP**: native pool (A2) vs MCP-only LSP servers (C5) first?
2. **Default permission profile** for `lsp_*` tools (read-only tools — likely no approval).
3. **Node vs SEA** as primary Windows/Linux deliverable for 2.14+.