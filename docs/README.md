# Champ Documentation

> **Primary User Guide & Reference:** **[../README.md](../README.md)** consolidates Quickstart, Native Rust TUI & REPL, Models & Providers, Skills, MCP, LSP, Plugins, Teams, Policy & Audit, Board, Index & Search, Config & Env Vars, SSH Remote Development, and Legacy TS fallback into one document.

| Guide | Covers |
|---|---|
| [Installation](INSTALL.md) | **Rust-first** release install, `CHAMP_RUST_ONLY` git build, optional `champ-ts`, VS Code `.vsix`, first-run local setup |
| [Local Champ](LOCAL_CHAMP.md) | Default security-first SKU: native binary, Ollama defaults, policy, native tools |
| [Security positioning](SECURITY_POSITIONING.md) | How Champ’s policy, audit, and sandbox layers compare to other coding agents |
| [User Guide](USER_GUIDE.md) | Provider setup, VS Code modes/tools/@-context, headless CLI, skills, rules, agent teams, custom agents, MCP, shortcuts, and troubleshooting |
| [Configuration & Models](CONFIG.md) | Config precedence (`providers.json`, `.champ/provider.json`, `~/.champ/config.yaml`), full YAML schema (incl. SSH, triggers, routing, telemetry), migration, and model/hardware sizing |
| [Tools Reference](TOOLS_REFERENCE.md) | Agent-facing tool contracts (`git`, `web_search`, SSH tools, and protocol-neutral `browser` adapters) |
| [Enterprise Policy](POLICY.md) | Policy layer precedence, rule format, permission profiles, workspace trust, managed-file fail-closed behavior, and `champ policy show/validate` |
| [RPC SDK](SDK.md) | Client contract (`src/sdk/index.ts`) for `champ --rpc` newline-delimited JSON-RPC control |
| [Architecture](ARCHITECTURE.md) | Extension host/CLI architecture, browser adapters, agent loop, context engine, hallucination mitigation, `EndpointRegistry` & `SmartRouter`, SEA measurements, DAG/team runners, RAG index, safety, and observability |
| [Interfaces & System Prompts](REFERENCE.md) | Core TypeScript module contracts (`LLMProvider`, `Tool`, `EndpointRegistry`, `AgentController`, webview messages) and system prompt/mode/agent templates |
| [Operations, Security & Publishing](OPERATIONS.md) | Development workflow, `scripts/champ` unified CLI, Marketplace/Open VSX publishing checklist, SAST/SCA/secret scanning, signed CLI releases, and Grafana telemetry dashboard |
| [Releasing](RELEASING.md) | Version source of truth, two-stage GitHub release automation, recovery triggers, and local version/install commands |
| [Grafana Dashboard](grafana/champ-analytics-dashboard.json) | Importable JSON dashboard for Champ observability metrics |

## Planning & Verification Records

| Document | Covers |
|---|---|
| [Local-first gaps](plans/LOCAL_FIRST_GAPS_IMPLEMENTATION.md) | Competitive gaps (index rebuild, doc alignment, narrow provider SKU) and workstreams E/A/F/G |
| [Native terminal agent](plans/NATIVE_TERMINAL_AGENT_PLAN.md) | Terminal daily-driver leadership: permissions UX, ratatui parity, setup, release matrix |
| [Rust CLI post-deprecation](plans/RUST_CLI_POST_DEPRECATION_PLAN.md) | Native index, LSP, provider wizard, Rust TUI parity |
| [**TS sunset + UX + README**](plans/TS_SUNSET_UX_README_PLAN.md) | **Master execution plan:** `champ-ts` removal (v3), ratatui-only TUI, webview shrink, README positioning; epics [#525](https://github.com/hellodk/champ/issues/525)–[#528](https://github.com/hellodk/champ/issues/528) |
| [**Decision: Maximum Rust**](plans/DECISION_MAXIMUM_RUST.md) | **Accepted:** TUI + extension share one Rust agent via RPC; MR-0 (W-RAT) before MR-2 default |
| [Ratatui P0 inventory](plans/RATATUI_P0_INVENTORY.md) | Ink → Ratatui screen map for [#526](https://github.com/hellodk/champ/issues/526) |
| [W-VERIFY V.1 checklist](plans/W-VERIFY_V1_CHECKLIST.md) | Terminal QA matrix; `pnpm run w-verify:v1-live` for automated + live session script |
| [Engineering Roadmap](IMPLEMENTATION_PLAN.md) | CI baseline, epic/workstream status (§4), acceptance criteria policy |
| [Production UX & Parity Plan](PRODUCTION_UX_IMPLEMENTATION_PLAN.md) | Ordered work to close open TUI/webview/docs issues (#336–#341, #356–#361); sync issues via `scripts/create-production-ux-github-issues.sh` |
| [Reliability & Security Plan (2026-11-30)](implementation-plan-2026-11-30.md) | P0/P1 defect inventory, fixes, and test gates |
| [Review Findings Verification](REVIEW_FINDINGS_VERIFICATION.md) | File:line verification evidence and re-check commands for issue #260 |
| [Historical Phase 0 Audit (Archive)](archive/IMPLEMENTATION_PLAN_PHASE0_2.0.2.md) | Archived `champ 2.0.2` Phase 0 baseline audit |
