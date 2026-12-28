# Champ Documentation

Welcome to **Champ** — a local-first, security-visible coding agent for the **terminal** (native Rust binary) and **VS Code**.

> **Quick Front Door:** Start with **[../README.md](../README.md)** for the overview, install snippet, Quickstart, and feature summary. Use the guides below for deeper tutorials, task recipes, reference contracts, and architecture.

---

## 1. Start Here (Tutorials)

| Guide | Covers |
|---|---|
| [Installation](INSTALL.md) | Rust-first release install, `CHAMP_RUST_ONLY` git build, VS Code `.vsix`, v3 (no global `champ-ts`) |
| [Local Champ](LOCAL_CHAMP.md) | Default security-first SKU: single native binary, Ollama defaults, policy, native tools |
| [User Guide](USER_GUIDE.md) | Provider setup, VS Code modes/tools/@-context, headless CLI, skills, rules, agent teams, MCP, shortcuts |

## 2. How-To Guides (Task-Oriented)

| Guide | Covers |
|---|---|
| [Using the Rust CLI & TUI](RUST_CLI_USAGE.md) | Native `champ` sessions, REPL, `!cmd`, indexing, logs, post-edit checks, TUI clipboard & mouse controls |
| [Enterprise Policy & Approvals](POLICY.md) | Policy layer precedence, rule format, permission profiles, workspace trust, fail-closed checks |
| [OS Sandboxing (Bubblewrap)](SANDBOX.md) | Three-layer shell sandbox, Linux `bwrap` `Auto` fail-closed default, opt-out & follow-up design |
| [OpenSRE MCP Workflows](OPENSRE_MCP_WORKFLOWS.md) | Read-only OpenSRE workflows over the existing MCP client |
| [Migrating from `champ-ts` (v2 → v3)](DEPRECATE_TS_CLI.md) | Sunsetting the legacy TypeScript global CLI in favor of native Rust `champ` |

## 3. Reference (Lookups)

| Guide | Covers |
|---|---|
| [Configuration & Models](CONFIG.md) | Precedence (`providers.json`, `.champ/provider.json`, `config.yaml`), full YAML schema, migration, model sizing |
| [Tools Reference](TOOLS_REFERENCE.md) | Agent-facing tool contracts (`git`, `web_search`, SSH tools, W3C WebDriver `browser` adapters) |
| [RPC SDK (`--rpc`)](SDK.md) | Client contract (`src/sdk/index.ts`) for `champ --rpc` newline-delimited JSON-RPC control |
| [Core Contracts & System Prompts](REFERENCE.md) | TypeScript module contracts (`LLMProvider`, `Tool`, `AgentController`, webview messages) & prompt templates |
| [Parent/Child Agent Contract](PARENT_CHILD_AGENT_CONTRACT.md) | `delegate_task` subagent states, transitions, and run budgets |

## 4. Explanation (Architecture & Security)

| Guide | Covers |
|---|---|
| [Architecture](ARCHITECTURE.md) | Native Rust agent, RPC bridge, browser adapters, RAG index, LSP, DAG/team runners, safety & observability |
| [Security Positioning](SECURITY_POSITIONING.md) | Threat model, control layers, runtime capability matrix, and deployment patterns |
| [Runtime Lifecycle](RUNTIME_LIFECYCLE.md) | Shared `RuntimeLifecycle` contract across CLI, TUI, RPC, HTTP, and subagents |
| [Tool Lifecycle](TOOL_LIFECYCLE.md) | Unified 7-stage tool lifecycle pipeline and tool-class contract matrix |

## 5. Operators & Contributors

| Guide | Covers |
|---|---|
| [Operations, Security & Publishing](OPERATIONS.md) | Dev workflow, `scripts/champ`, Marketplace/Open VSX publishing, SAST/SCA/secret scanning, signed releases |
| [Releasing](RELEASING.md) | Version source of truth, two-stage GitHub release automation, recovery triggers |
| [CI & Branch Policy](INTEGRATION_BRANCH_CI.md) | `develop` integration workflow, CI tiers, macOS opt-in, culprit branch policy |
| [Endpoint Smoke Tests](ENDPOINT_SMOKE_TESTS.md) | Ollama & OpenAI-compatible smoke suite and error taxonomy |
| [TUI QA Checklist](TUI_QA_CHECKLIST.md) | Manual QA matrix for Light/Dark themes and native Ratatui TUI modals |
| [Grafana Dashboard](grafana/champ-analytics-dashboard.json) | Importable JSON dashboard for Champ observability metrics |

---

## Planning, Benchmarks & Archive

- **[docs/blog/](blog/README.md)** — Practical guides, workflows, and SVG-illustrated tricks for working with Champ in real repositories (including [Big Repositories With Smaller Local Models](blog/big-repos-with-local-models.md)).
- **[docs/plans/](plans/README.md)** — Active engineering plans, ADRs, checklists, and benchmark baselines (including the [Engineering Roadmap](IMPLEMENTATION_PLAN.md) and [LSP Benchmark Baseline](plans/LSP_BENCHMARK_BASELINE.md)).
- **[docs/archive/](archive/)** — Historical audits, dated implementation plans, and completed verification records.
- *Historical reference:* [TUI_UX_REFRESH.md](TUI_UX_REFRESH.md) is an archived Ink TUI audit (`src/tui/`) retained for context.
