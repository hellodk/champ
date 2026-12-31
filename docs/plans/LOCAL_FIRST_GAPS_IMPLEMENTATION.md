# Local-first gaps — implementation plan

**Product intent:** security-first coding agent with **local LLM by default**, **narrow provider surface**, **task-aware routing**, and **workspace RAG** — not a 500-model marketplace.

**Status:** workstreams **E** and **A** (index) shipped; **F** (narrow provider SKU in UI) and **G.4** spikes remain.

**Related:**

- [LOCAL_CHAMP.md](../LOCAL_CHAMP.md) — default SKU and native CLI scope
- [INSTALL.md](../INSTALL.md) — installation paths (Rust-first)
- [SECURITY_POSITIONING.md](../SECURITY_POSITIONING.md) — how Champ compares on controls
- [RUST_CLI_POST_DEPRECATION_PLAN.md](RUST_CLI_POST_DEPRECATION_PLAN.md) — detailed Rust parity workstreams (index, LSP, TUI)
- [NATIVE_TERMINAL_AGENT_PLAN.md](NATIVE_TERMINAL_AGENT_PLAN.md) — terminal category leadership (permissions, TUI, setup, Windows release)

---

## 1. Gap inventory

| # | Gap | User impact | Priority | Owner workstream |
|---|-----|-------------|----------|------------------|
| G1 | **Docs/marketing still describe “7 providers”** as the hero story | Buyers think Champ = another multi-cloud IDE; conflicts with local SKU | P0 | Docs (this plan §2) |
| G2 | ~~Rust-only install cannot rebuild/watch the RAG index~~ **Closed (PR #398)** | Native `champ index --rebuild` / `--watch` | — | `cli-rs/src/index_cmd.rs` |
| G3 | **Install docs mixed Node-first vs Rust-first** | Wrong prerequisites (`node` for headless users) | P0 | [INSTALL.md](../INSTALL.md), README, USER_GUIDE |
| G4 | **Security story not collected in one place** | Hard to compare vs Crush permissions / Kilo sandbox | P1 | [SECURITY_POSITIONING.md](../SECURITY_POSITIONING.md) |
| G5 | ~~Provider quick-setup on Rust~~ **Closed (setup --yes --ollama + TUI F1)** | Ink still has richer multi-step wizard for advanced providers | — | `setup_cmd.rs`, TUI onboarding |
| G6 | ~~Rust TUI daily-driver parity~~ **Closed ([NATIVE_TERMINAL_AGENT_PLAN](NATIVE_TERMINAL_AGENT_PLAN.md))** | Native Ratatui TUI (legacy Ink TUI removed) | — | `tui_app.rs`, `cli-rs/src/tui/*` |
| G7 | **Windows OS-level sandbox** | Linux bubblewrap documented; Windows uneven vs Kilo (no OS sandbox) | P2 | OPERATIONS + safety |
| G8 | ~~Narrow provider SKU in product UI~~ **Closed (Rust TUI onboarding + `/endpoints`)** | Local-first presets (Ollama + OpenAI-compatible) shown up front; cloud APIs under Advanced note | — | `cli-rs/src/tui/render.rs` |

---

## 2. Workstream E — Documentation & narrative alignment (P0)

**Goal:** Public docs match [LOCAL_CHAMP.md](../LOCAL_CHAMP.md): **Ollama + one OpenAI-compatible slot + optional single cloud escape hatch**.

### E.1 Tasks

| # | Task | Files | Done when |
|---|------|-------|-----------|
| E.1.1 | Central **installation** guide (Rust release → git rust-only → extension → optional `champ-ts`) | `docs/INSTALL.md`, README, USER_GUIDE | Headless path never requires Node in the primary flow |
| E.1.2 | README **Providers** section → “default SKU” + link to CONFIG “advanced providers” | `README.md` | First paragraph mentions local-first, not provider count |
| E.1.3 | Index new docs in hub | `docs/README.md` | INSTALL + SECURITY_POSITIONING + this plan listed |
| E.1.4 | Local Champ links install + interim index workflow | `LOCAL_CHAMP.md`, `RUST_CLI_USAGE.md` | Clear until G2 ships |
| E.1.5 | CONFIG provider section: **recommended** vs **advanced** tables | `docs/CONFIG.md` | Ollama + openai-compatible labeled recommended |

### E.2 Acceptance criteria

- [x] New contributor can install with **curl → Rust `champ`** using only [INSTALL.md](../INSTALL.md).
- [x] README feature list leads with security + routing + RAG, not “7 provider kinds”.
- [x] Vitest doc tests still pass (`test/unit/docs/readme-install.test.ts`, `install-from-git-script.test.ts`).

### E.3 Estimate

**3–5 days** (mostly prose; no runtime change).

---

## 3. Workstream A — Native index rebuild & watch (**shipped**)

**Status:** Landed on `master` via PR **#398** (`feat/rust-native-parity`). Rust-only installs use `champ index --rebuild` and `champ index --watch` without Node.

Historical detail: [RUST_CLI_POST_DEPRECATION_PLAN.md §3](RUST_CLI_POST_DEPRECATION_PLAN.md#3-workstream-a--native-index-rebuild--watch).

### Milestones

| Milestone | Deliverable | Unblocks |
|-----------|-------------|----------|
| **A-M1** | Embedding HTTP client (Ollama + `/v1/embeddings`) + manifest write | Doctor embedding check |
| **A-M2** | `champ index --rebuild` native | Remove “champ-ts index” from INSTALL primary path |
| **A-M3** | `champ index --watch` (`notify` debounce) | VS Code–less dev loop |
| **A-M4** | CI fixture under `test/fixtures/index/` | Regression gate |

### Acceptance criteria (G2 closed)

- [x] `PATH` contains only `~/.local/bin/champ` (no Node): `champ index --rebuild` → `codebase_search` returns hits (`parity_integration.rs`).
- [x] `champ index --watch` updates manifest after save (native watcher in `index_cmd`).
- [x] User-facing docs updated: [INSTALL.md](../INSTALL.md), [RUST_CLI_USAGE.md](../RUST_CLI_USAGE.md), [LOCAL_CHAMP.md](../LOCAL_CHAMP.md) — no primary dependency on `champ-ts` for indexing.

### Estimate

**3–4 weeks** engineering (matches post-deprecation A.1 table).

---

## 4. Workstream F — Recommended provider SKU (P2)

**Goal:** Implement “few providers” in configuration UX, not only in prose.

| # | Task | Acceptance |
|---|------|------------|
| F.1 | `champ setup` default: single Ollama endpoint + `nomic-embed-text` assignment for `embedding` task | `providers.json` has `default`, `coding`, `embedding` on one local endpoint |
| F.2 | `champ provider add --kind openai-compatible` as the **only** documented second slot (vLLM/LM Studio) | USER_GUIDE + onboarding step 2 |
| F.3 | Hide or collapse Anthropic/OpenAI/Gemini behind `champ provider add --advanced` or docs-only | Default TUI/VS Code onboarding shows local + optional one cloud |
| F.4 | Smart Router docs: escalation chain **local → optional cloud** with circuit breaker | Example in CONFIG `routing:` |

**Estimate:** 1–2 weeks after F.1 design sign-off.

---

## 5. Workstream G — Security positioning & hardening (P1–P2)

| # | Task | Reference |
|---|------|-----------|
| G.1 | Publish comparison matrix | [SECURITY_POSITIONING.md](../SECURITY_POSITIONING.md) |
| G.2 | Document Windows vs Linux isolation matrix in OPERATIONS | [OPERATIONS.md § Command isolation by platform](../OPERATIONS.md#command-isolation-by-platform) |
| G.3 | “Explain last routing decision” + audit verify in enterprise quickstart | USER_GUIDE snippet |
| G.4 | Optional: OS sandbox feature parity study (Kilo-style) on Linux first | Spike → issue |

**Estimate:** G.1 + G.2 = **2–3 days**; G.4 = separate epic.

---

## 6. Sequencing

```mermaid
flowchart LR
  E[E: Docs + INSTALL] --> A[A: Native index]
  A --> F[F: Narrow provider SKU]
  E --> G1[G: Security doc]
  A --> C[C: Provider wizard Rust]
  D[D: Rust TUI parity]
  F --> D
```

**Recommended order:**

1. **E** (this PR) — immediate credibility for local-first installs.
2. **A** — closes the largest technical gap vs other **native CLI agents** (“single binary” story).
3. **G.1–G.2** — sales/engineering alignment.
4. **F** — product UX matches strategy.
5. **C, D, G.4** — longer horizons (see post-deprecation plan).

---

## 7. Verification checklist (release gate for “local-first credible”)

Run before claiming G1–G3 closed:

```bash
# Doc tests
pnpm exec vitest run test/unit/docs/

# Rust-only smoke (no champ-ts on PATH)
export PATH="$HOME/.local/bin:$PATH"
champ setup
champ doctor
champ index --status
champ index --rebuild

# Policy / audit
champ policy validate
```

---

## 8. Doc change log

| Date | Change |
|------|--------|
| 2026-12-18 | Initial plan: gaps G1–G8, workstreams E/F/G, links to INSTALL + SECURITY_POSITIONING |
| 2026-12-18 | Workstream **E** complete; G.2 platform matrix in OPERATIONS; G1/G3/G4 (doc) closed — G2 (native index) still open |
| 2026-12-18 | Docs aligned with native index (PR #398); **G2** closed; CI fix for isolated `team_runner` test env |