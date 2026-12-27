# Changelog

All notable changes to Champ will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- **Ratatui TUI mouse & UX polish (#642, #650–#656)** — clickable slash commands and modals, multiline prompt wrapping/scrolling/navigation, sandbox chip click toggle, overflow auto-recovery, clean `/clear`, grapheme-aware masked `SingleLineEditor`, `m=Models` CRUD modal with active-model removal guard, and expanded `EndpointHealthStatus` diagnostics.
- **Parent-child agent contract, run budgets & eval suite (#643–#645)** — `SubagentRunState` transition enforcement, run budgets, and `agent_eval_suite` baseline (`docs/PARENT_CHILD_AGENT_CONTRACT.md`).
- **OpenSRE MCP workflows & endpoint smoke tests (#658–#659)** — read-only OpenSRE MCP integration workflows and 4-category smoke suite (`docs/OPENSRE_MCP_WORKFLOWS.md`, `docs/ENDPOINT_SMOKE_TESTS.md`).
- **LSP hardening & benchmark baseline (#646–#649)** — canonical config resolver, lifecycle restart hardening, `LspServerState` surfaced in TUI details, and workspace discovery benchmark (`docs/plans/LSP_BENCHMARK_BASELINE.md`).

## [3.1.0] — 2026-12-26

### Added

- **TUI `/sandbox` command & approval highlighting (#635)** — `/sandbox` command, mode signals, scroll fixes, highlighted commands/steps/diffs/options in prompts, and native clipboard selection retention.
- **Shell execution & loop guard hardening (#636)** — preserve shell exit status, tighten loop guard, cap tool cards, and Windows session path validation.

### Changed

- **Routine CI matrix (#637–#639)** — Linux amd64 + macOS arm64 routine CI (`windows-latest` jobs disabled); inline markdown rendering, wrap gutter preservation, and W3C WebDriver architecture docs.

## [3.0.1] — 2026-12-25

### Fixed

- **TUI mouse selection & job wall-clock budgets (#626, #627, #633)** — map mouse selection to terminal cells (#574), bound background jobs and turn wall-clock budgets (#558), and stabilize Rust CI cold-start diagnostics.

## [3.0.0] — 2026-12-25

### Changed

- **v3.0.0 TS CLI sunset ([#525](https://github.com/hellodk/champ/issues/525))** — npm pack is metadata-only; no `champ-ts` global bin; `install.sh` rejects `CHAMP_INSTALL_TS=1` and signed npm tarball installs.
- **Webview bootstrap ([#600](https://github.com/hellodk/champ/issues/600))** — `static/main.js` removed; `chat-shell-bootstrap.ts` ships in `components.js`.
- **`install-from-git.sh`** — installs Rust `champ` on PATH; builds local `dist/cli.js` for dev only (no global `champ-ts`).

### Added

- **`pnpm run w-verify:v1-live`** — W-VERIFY V.1 automated matrix plus live session script.

## [2.14.0] — 2026-12-18

### Added

- **Rust CLI Phase 3 cutover** — GitHub `install.sh` installs the native Rust `champ`
  binary by default (no Node on PATH). Optional `CHAMP_INSTALL_TS=1` installs the
  legacy TypeScript CLI as `champ-ts`. Release CI publishes static Rust archives
  per target (`champ-<version>-<triple>.tar.gz`).
- **Rust CLI Phase 4 preview TUI** — ratatui-based interactive shell in `cli-rs`
  (`--tui` / bare `champ` on a TTY) using the Rust agent loop; full Ink UI remains
  on `champ-ts`.

### Changed

- **npm global bin deprecated** — `package.json` exposes `champ-ts` instead of
  `champ`. Headless users should use the Rust binary; TypeScript is for Ink TUI,
  LSP-heavy paths, and the VS Code extension bundle.

## [2.10.5] — 2026-12-05

### Fixed

- **CLI command validation, model details, and turn outcomes** (#320) — reject
  unknown single-token commands instead of sending typos to an LLM; fail empty
  turns cleanly; clarify `champ models --details` unprobed vs failed metadata;
  shorten local cache labels; expand CLI/RPC regression coverage.

## [2.10.4] — 2026-12-05

### Fixed

- **Security, budget, and runtime hardening** (#314) — reject workspace rule
  symlinks/non-regular files gated on workspace trust; enforce `VALID_TEAM_TOOLS`
  plus static team allowlist on dynamic `SPAWN`; block CGNAT `100.64.0.0/10`
  and hex-normalized IPv4-mapped IPv6 in `url-guard`; recursively redact nested
  secrets in session logs; route MCP sampling through `BudgetEnforcer`,
  `MetricsCollector`, and `AuditLog`; add shared `TeamTokenBudget` throttling;
  guard terminal DAG dependencies; cap MCP stdio stdout and filter child env;
  use bounded tail reads in `AuditLog`; normalize Windows rule paths.

## [2.10.3] — 2026-12-05

### Fixed

- **Installer & updater cleanup** (#313) — scan `PATH` prefixes and active
  prefix for shadowing `champ` binaries/shims/stale `node_modules/champ` after
  install verification, clean writable artifacts, and print exact removal/PATH
  guidance when anything remains.

## [2.10.2] — 2026-12-02

### Fixed

- **Atomic release publishing** (#309) — verify CLI `--version` smoke test,
  VSIX contents, `install.sh` parity, and `.sha256.sig` before tagging, and
  publish draft GitHub releases idempotently without uploading duplicate
  `install.sh` assets.

## [2.10.1] — 2026-12-02

### Fixed

- **P1–P3 audit remediation** (#308) — harden `fetch_url` redirect SSRF and
  20 KB streamed limit, `web_search` timeouts, Gemini stream aborts, SSE terminal
  statuses, team rejection persistence, index persistence errors, cross-process
  `AuditLog` locking, transactional `generate_doc`/`generate_diagram` writes,
  recursive `ToolRegistry` arg validation, git/browser per-action approvals and
  Playwright SSRF route blocking, host-confirmed diff overlay hunks, and
  CLI/script updater rollback verification.

## [2.10.0] — 2026-12-02

### Added

- **Operational visibility & safe UX** (#306) — always-visible operational
  status panel in VS Code webview and Ink TUI; action-specific approvals and
  previews across git, browser, shell, test, and file tools; live agent team
  DAG state; conflict-safe diff review with durable hunk decisions; top-level
  `champ doctor` diagnostics.

### Fixed

- **Execution, containment, and diff isolation** (#304) — route `run_tests`
  through `ExecutionBackend`; spawn SSH with `shell: false`; enforce `realpath`
  containment on `generate_diagram` and `resolveInWorkspace`; preserve exact
  diff hunk reconstruction; isolate `git_commit` staging with `--only`; fail
  closed on `CHAMP_REQUIRE_OS_ISOLATION=1` when Bubblewrap is unavailable.
- **pnpm-global prefix inference** (#303) — detect `pnpm-global` install
  prefixes in `champ update` and warn on `PATH` shadowing.

## [2.9.0] – [2.9.5] — 2026-11-30 – 2026-12-01

### Added & Fixed

- **2.9.5** (#300, #301) — clarify release installer fallback wording.
- **2.9.4** (#298, #299) — harden probe cleanup and add release `install.sh`
  with signed tarball verification.
- **2.9.3** (#295, #297) — report explicit version transitions in `champ update`.
- **2.9.2** (#293, #294) — fix CLI slash command gaps, abort/OSC11 leaks, and
  override `cross-spawn` to patched releases.
- **2.9.1** (#290) — harden team/index paths and honor `champ.maxIterations`.
- **2.9.0** (#288, #289) — harden security, shell policy, indexing integrity,
  and cost estimation; show edit diffs in TUI approval/review screens; drop bold
  SGR under `NO_COLOR`.

## [2.8.0] – [2.8.9] — 2026-11-28 – 2026-11-29

### Added & Fixed

- **2.8.9** (#276, #277, #278, #281) — verifiable coding turns (`apply_hunks`,
  ranked repo map, post-mutation verification pass), typed team roles, TUI
  cursor editing, and theme probe hardening.
- **2.8.6 – 2.8.8** (#271–#275) — release signing public key installation,
  quarantined stale artifacts, hardened releases/audit/telemetry/alerts, bound
  `SPAWN` and abort-aware critique, RPC EOF hardening, and safe file mutations.
- **2.8.0 – 2.8.5** (#231–#248) — mouse selection & clipboard copy (OSC 52 /
  local helpers) in TUI, `/copy`, deleted-CWD startup resilience, and P0/security
  hardening across command sandboxes, path resolution, and scanners.

## [2.4.0] – [2.7.2] — 2026-11-28

### Added & Fixed

- **2.7.x** (#213–#229) — turn-based collapsible TUI transcript, per-request
  usage/context telemetry, resume reconstruction, visible tool target redaction,
  and live `/compact` preserving `/checkpoint` boundaries.
- **2.5.0 – 2.6.0** (#208–#211) — consolidated endpoint onboarding and
  scoped model routing (`champ model use/smart/scope/pool/failover`).
- **2.4.0** (#198–#207) — `Lifecycle` + `ActivationContext` DI, polyglot AST
  declaration chunking + reciprocal rank fusion, traceable execution correlation,
  and TUI rendering optimizations.

## [2.1.0] – [2.3.0] — 2026-11-25

### Added & Fixed

- **2.3.0** (#190–#196) — TUI backscroll redesign, paste support, alternate
  screen buffer, approval previews, and context/retry hardening.
- **2.1.0 – 2.2.2** (#166–#175) — automated versioned release workflow (`release.yml`),
  both VSIX and CLI tarball artifacts, and TUI theme alignment.

## [2.0.1] – [2.0.5] — 2026-09-12 – 2026-11-25

### Added & Fixed

- **Headless CLI & TUI** — standalone `champ` binary (`dist/cli.js`), Ink TUI,
  JSONL sessions (`--session`), `--json` events, `--rpc` SDK (`src/sdk/`),
  `champ setup`/`provider`/`models`/`config`/`policy`/`index`/`team`/`board`/`update`,
  explicit permission profiles, and W3C WebDriver default browser architecture
  (#139–#161).

## [2.0.0] — 2026-09-01

### Added

- **Thinking / chain-of-thought UI** — reasoning emitted by any reasoning-capable
  model now renders in a collapsible `🧠 Thinking` section above the final answer
  instead of leaking into the response body. The section shows `Thinking…` while
  streaming and `Thinking` when complete, and is collapsed by default with a
  clickable header to expand.
- **Generic reasoning support** — reads `reasoning_content`, `reasoning`, or
  `reasoning_text` streaming fields (`src/providers/openai-compatible.ts`) and
  routes inline `<thinking>…</thinking>` tags from content deltas
  (`src/providers/thinking-tag-router.ts`) into the Thinking UI, split safely
  across chunk boundaries.

## [1.8.1] — 2026-08-31

### Fixed

- **Config hot-reload** — changes to `~/.champ/config.yaml` are now picked up
  without a window restart. A file watcher reloads the config live and applies
  it to running sessions (#129, #130).

## [1.8.0] — 2026-08-30

### Changed

- **Single source of config** — all configuration now comes from
  `~/.champ/config.yaml` only. Workspace-local `.champ/config.yaml` is no
  longer read, written, or watched, so config can't branch per-repo or leak
  keys into committed projects (#126).
- **Standard codicons in the mode picker** — replaced emoji icons with VS
  Code's built-in codicons (agent, ask, manual, plan, composer) (#125).

### Fixed

- **Provider discovery auth** — the model-discovery probe now sends the
  configured API key, so self-hosted endpoints that require auth return
  their models correctly (#123).
- **Config persistence** — provider/model selections from the settings
  overlay and Add-Model dialogue are saved into `~/.champ/config.yaml`
  instead of VS Code settings (#123).

## [1.6.161] — 2026-07-18

### Added

- **Local Model dialogue** — guided 3-step wizard in the model picker for
  configuring local/self-hosted models (#56).
- **Browser automation tool** — `browser_tool` for navigate/click/screenshot
  UI testing and automation (#70).
- **Autonomous test-driven fix loop** — iterates test suite → analyze → fix →
  re-run until green (#65).
- **Sub-agent delegation tool** — `delegate_task` spawns a scoped sub-agent
  (file / directory / workspace) via the live agent controller.
- **Git-aware PR tool** — `git_tool` for autonomous pull-request creation (#60).
- **Persistent checkpoints** — checkpoints now persist to disk and restore on
  extension restart (#64).
- **Atomic multi-file transactional edits** — all-or-nothing multi-file
  edits with multi-root workspace config resolution (#61, #58).
- **Advanced command sandboxing** — allowlist/denylist, path validation, and
  audit logging as a defense-in-depth layer for terminal commands (#69).
- **Provider init retry** — 10s init timeout with an inline "retry" button and
  a `reloadProvider` command when provider initialization fails.

### Fixed

- Correct `CheckpointManager` initialization to use `waitForLoad()` instead of
  the nonexistent `initialize()` method that crashed activation.
- `browser_tool` result metadata uses the canonical `screenshot` field.
- `delegate_task` scope argument narrowed to its valid union after validation.
- Advanced sandbox YAML config parser typing.
- Lazy-loaded `IndexingService` / `MultiAgentRunner` to reduce activation time
  and prevent stale `onChange` callbacks (generation counter).

### Performance

- Parallel indexing, embedding cache, HNSW ANN vector store, and lazy module
  imports (carried over from 1.6.160).

## [1.6.5] — 2026-04-27

### Added

- **MCP full integration** — tools from any MCP server configured in
  `.champ/config.yaml` under `mcp.servers` are now registered in the
  tool registry and available to the agent as `mcp_{server}_{tool}` calls.
- **Secret interpolation** — MCP server `env:` values support
  `${{ secrets.KEY }}` syntax, resolved from VS Code SecretStorage.
- **Dynamic reconnect** — changing `mcp.servers` in the YAML config
  reconnects new servers and disconnects removed ones without restart.
- **Approval gating** — all MCP tool calls require user approval by
  default (same as `run_terminal_cmd`).
- **Reentrancy guard** — rapid config reloads cannot double-connect the
  same MCP server.

## [1.6.3] — 2026-04-27

Security and reliability fixes from external audit.

### Fixed

- **PII credit card regex** — tightened to require 4-4-4-4 grouping with separators; no longer matches arbitrary integer literals, timestamps, or variable values in code
- **PII Amex coverage** — added detection for 15-digit Amex (4-6-5 format) and 13-digit Visa (4-3-3-3), which the previous pattern missed
- **PII phone regex** — requires explicit formatting (dashes, parens, or `+CC` prefix); no longer matches semver strings, dates, or function arguments
- **Prompt guard false positives** — tightened 8 over-broad patterns; "act as a code reviewer", "how do I prevent jailbreaks", and "New instructions for deployment:" no longer blocked
- **Prompt guard restored-session gap** — sessions restored from disk at boot now receive the correct `promptGuard.enabled` setting from config
- **PromptGuard SAFE_RESULT mutation** — guard now returns a fresh object on every safe result, preventing callers from corrupting subsequent checks
- **Context window compression** — `ContextWindowManager.fitMessages` now wired into `processMessage`; long conversations no longer overflow the model's context window and corrupt responses
- **Smart routing history corruption** — routing to a provider with a different tool calling format (native JSON vs. XML prompt-based) is now blocked when conversation history exists
- **Indirect injection** — tool output (file contents, command results) now scanned for prompt injection payloads before being added to conversation history
- **PII redaction notice** — a `🔒 N value(s) redacted` notice appears in the chat when user input is cleaned before sending to the LLM
- **Session auto-pruning** — sessions are automatically pruned on startup to the 100 most recent; sessions older than 90 days are removed

### Added

- `agent.promptGuard.enabled: false` config option to disable prompt injection blocking for security research workflows

## [1.6.0] — 2026-04-22

Multi-agent workflows, rich content (images + generated docs/diagrams),
OTLP telemetry export, UX improvements, and a full security audit pass.

### Added

- **Multi-agent runner** — new `champ.runMultiAgent` command runs a full
  Planner → Context → Code → Reviewer → Validator pipeline with live
  progress events streamed to the chat panel.
- **Per-run analytics** — `AgentAnalytics` tracks task timing, token usage,
  and tool calls per agent. `champ.showAnalytics` displays a markdown
  summary in an output channel after each run.
- **Image attachments** — attached images are now sent as vision
  `ContentBlock`s to capable providers (Claude, OpenAI, Gemini). Providers
  without vision support receive a text note instead of silently dropping
  the image.
- **`generate_diagram` tool** — agents can write mermaid diagrams directly
  to `.md` files (`# title` + triple-backtick mermaid fencing).
- **`generate_doc` tool** — agents can write architecture/technical
  documents with a `<!-- generated by Champ -->` provenance header.
- **OTLP/JSON telemetry export** — opt-in `telemetry:` block in
  `.champ/config.yaml` exports run analytics to any OTLP or plain-JSON
  HTTP endpoint after each completed run.
- **Offline telemetry buffer** — `EventBuffer` (FIFO, 1 000-event / 5 MB
  dual cap, drops-oldest) stores events when the endpoint is unreachable;
  `AnalyticsExporter` replays them with exponential-backoff retry
  (5 s → 10 s → 20 s → 40 s → 300 s cap).
- **Grafana dashboard** — `docs/grafana/champ-analytics-dashboard.json`
  ships a ready-to-import 6-panel dashboard (runs/hour, P95 latency,
  tokens/day, error rate, tool frequency, user activity table).
- **Chat draft persistence** — typed text is no longer lost when switching
  to the file explorer or another panel (`retainContextWhenHidden: true`).
- **Message queue** — pressing Send (or Enter) while a response is in
  flight queues the message instead of dropping it. A "N queued" badge
  shows the count; queued messages are sent automatically in order.

### Fixed

- **False "no provider line" warning** — selecting the already-active
  provider from the model picker incorrectly fired a config warning.
  Fixed: existence of `provider:` is now checked independently of whether
  the replacement string changed.
- **Extension analytics boot gap** — sessions restored from disk on boot
  were not wired to `AgentAnalytics` because `loadProvider()` ran before
  `importSessions()`. Fixed with a post-restore wiring pass.
- **Output channel leak** — `createOutputChannel("Champ Analytics")` was
  called on every `champ.showAnalytics` invocation. Fixed: singleton
  created once on activation.
- **`deleteSession` fallback not wired** — when the last session was
  deleted, the fallback `createSession()` didn't call `setAnalytics`.

### Security (audit fixes)

- **CSP nonce** — replaced `Math.random()` with `crypto.randomBytes(32)`
  so the Content Security Policy nonce is cryptographically unpredictable.
- **Approval leak** — `handleCancel()` now rejects and clears all pending
  tool-approval promises so they don't accumulate across requests.
- **Deactivate cleanup** — `saveActiveTimeout` and `analyticsChannel` are
  now properly cleared/disposed in `deactivate()`.
- **MCP timer leak** — the 30-second request timeout handle is now stored
  and `clearTimeout`-ed on resolution and process exit.
- **Symlink traversal** — `resolveInWorkspace()` now calls
  `fs.realpathSync()` after `path.resolve()` and re-checks the workspace
  boundary, blocking symlinks that point outside the root.
- **Abort after tool** — abort signal is re-checked after each tool
  completes; cancelled results are no longer committed to history.
- **Iteration cap notification** — the agent now emits a visible ⚠️
  warning when the 25-iteration limit is hit instead of silently stopping.
- **CommandSandbox documentation** — prominent warning added that the
  denylist is best-effort; the approval dialog is the primary defence.

## [1.5.0] — 2026-04-22

Full audit pass: routing config, smart autocomplete model, cloud provider
display, and a sweep of bugs found in an external audit of the extension.

### Added

- **Smart routing config in YAML** — `routing:` block supports `mode: smart|manual`
  and per-task model overrides (`coding:`, `chat:`, `completion:`, `embedding:`).
  SmartRouter now reads this on every config reload.
- **Autocomplete-specific provider/model** — `autocomplete.provider` and
  `autocomplete.model` in YAML are now wired to the inline completion provider,
  so ghost-text can use a fast small model while chat uses a larger one.
- **`withModel` on all providers** — `OllamaProvider`, `OpenAICompatibleProvider`
  (covers llama.cpp + vLLM) now implement `withModel(id)` so SmartRouter can
  route to the actual running model name without creating a full new instance.
- **Model name persists on selection** — when the user picks a model from the
  picker, the `providers.{name}.model` field in `.champ/config.yaml` is updated
  so the choice survives a restart.

### Fixed

- **Ollama 404 shows the real error** — previously showed "404 Not Found"; now
  reads the response body and surfaces Ollama's message (e.g. "model not found,
  try pulling it first").
- **Cloud providers no longer show `[offline]`** — claude, openai, and gemini
  entries in the model picker now appear normally (they don't need a `baseUrl`);
  only unreachable local servers are labelled `[offline]`.
- **Settings gear opens config file** — the gear icon in the chat panel now runs
  `Champ: Generate Config File` (opens `.champ/config.yaml`) instead of the
  VS Code settings panel.
- **Removed dead plain-text API key settings** — `champ.claude.apiKey`,
  `champ.openai.apiKey`, and `champ.gemini.apiKey` were never read (keys live
  in SecretStorage); removed to avoid confusion.
- **Fixed `llamacpp.baseUrl` default** — was `http://localhost:8080`, now
  correctly `http://localhost:8080/v1`.
- **Fixed `ollama.model` default** — was `llama3.1`, now `qwen2.5-coder:7b-instruct`
  to match the onboarding template and YAML generator.
- **Added `vllm.apiKey` setting** — was missing from the VS Code settings schema.
- **SmartRouter emits once on first discovery** then only on list changes,
  preventing noisy UI redraws when the model list doesn't change.
- **SmartRouter discovery timeout** increased 3 s → 5 s for slower machines.
- **Removed duplicate model detection** — `autoDetectModels()` was running
  alongside SmartRouter's own discovery; removed the duplicate.
- **`inlineProviderRef` moved before `AgentManager`** creation to match usage order.
- **`createStubProvider` typed correctly** — generators were cast to
  `AsyncIterable<never>` via `as never`; fixed to `AsyncIterable<StreamDelta>`.
- **`activeProviderConfig()` no longer throws** for cloud providers with no
  `providers:` entry in YAML (returns empty config instead).
- **`maxIterations` validated as ≥ 1** in ConfigLoader (was accepting 0 or negative).
- **Onboarding template descriptions** now include the prerequisite install
  command so first-time users know what to run.

## [1.3.2] — 2026-04-11

First marketplace release. Full-featured AI coding agent with local
LLM support, multi-session chat history, and UI.

### Added
- **VS Code Chat participant** — `@champ` now appears in VS Code's built-in
  Chat view.
- **History icon** in the chat header — toggles the session overflow
  menu showing all past conversations.
- **Tabbed session UI** — browser-style tabs, time-grouped history,
  rename/delete/archive via context menu.
- **Model picker popup** — search + auto-detected models
  with `(autodetected)` tags.
- **Mode picker popup** — Chat / Agent / Plan / Manual / Composer with
  icons and descriptions.
- **Per-message action bar** — copy, delete, retry, helpful/not-helpful
  buttons on hover.
- **4-option approval dialog** — Allow / Allow for Session / Deny /
  Deny & Stop.
- **Auto-detected models** — queries Ollama `/api/tags` and
  OpenAI-compatible `/v1/models` to populate the picker automatically.
- **Historical chat persistence** — all sessions save to
  `.champ/sessions/*.json` and restore on VS Code reload.
- **Codicon icons** — replaced all emoji with VS Code's native icon
  font for a polished IDE-native look.

### Fixed
- **Startup performance** — moved provider loading, skill loading, and
  session restore to fire-and-forget background work so `activate()`
  returns immediately.
- **Ollama 400 Bad Request** — stale `tool` role messages in restored
  history are now mapped to `user` role.
- **Qwen raw tokens leaking** — removed Qwen from the native tool
  calling list; added defensive stripping of `<｜tool▁...｜>` tokens
  in the text stream forwarder.
- **Session persistence wiring** — stream delta listener is now on the
  active session's controller, not the standalone agent. Sessions
  actually save after every message.
- **Mutually exclusive pickers** — opening one picker now closes the
  other.
- **File upload** — webview CSP blocked native `<input type="file">`;
  attach now routes through `vscode.window.showOpenDialog` via an
  `openFilePickerRequest` message.
- **Approval dialog missing** — webview had no handler for
  `approvalRequest`, causing tools to hang on "Running..." forever.
- **Message body tofu rendering** — codicon font was leaking into
  `.message .body` via CSS inheritance.

## [0.1.6] — 2026-04-08

Skills Phase D — slash-command autocomplete dropdown in the chat
input. The Skills feature is now complete.

### Added

- **Webview message protocol**: `skillAutocompleteRequest`
  (webview→extension) and `skillAutocompleteResponse`
  (extension→webview), with type guards and factory helpers.
- **ChatViewProvider handler** for `skillAutocompleteRequest`. Looks
  up matches in the SkillRegistry via `matchPrefix()` and replies with
  a `skillAutocompleteResponse` carrying the prefix (so the webview
  can ignore stale responses) and the suggestion list. Returns empty
  when no registry is attached.
- **Webview UI dropdown** (`webview-ui/dist/main.js`):
  - Triggers on input when the user has typed `/<word>` at the very
    start of the input area
  - Posts an autocomplete request on every keystroke, ignores stale
    responses via the `lastSkillPrefix` guard
  - Renders a dropdown above the textarea with skill name + description
  - **Keyboard navigation**: Arrow Up/Down to highlight, Tab/Enter
    to accept, Esc to dismiss
  - Mouse hover highlights, mousedown selects
  - Accepting a completion writes \`/<name> \` into the textarea (with
    trailing space) and moves the caret to the end so the user can
    immediately type their argument
- **CSS styling** (`webview-ui/dist/main.css`): dropdown sits above
  the textarea, uses VS Code theme variables, highlighted row matches
  the editor's active selection color.

### Tests

- 442 passing (up from 436, **+6 new**):
  - 3 new message-protocol tests (factory helper + guard, including
    rejection of unrelated messages)
  - 3 new ChatViewProvider handler tests (matching response, no
    registry returns empty, empty prefix returns all)

### What this completes

Skills Phases A, B, C, and D are now all shipped. The feature is
end-to-end usable: 8 built-in slash commands plus user-defined skills
loaded from `.champ/skills/`, all discoverable via the autocomplete
dropdown, all expandable in the chat input.

## [0.1.5] — 2026-04-08

The "Skills" release. Adds reusable named prompt templates triggered
with `/<name>` from the chat input. Implements Phases A, B, and C of the
skills design. Phase D (slash autocomplete dropdown) is deferred to a follow-up.

### Added — Skills system

- **`src/skills/types.ts`** — `Skill`, `SkillFrontmatter`, `SkillSource`
  type definitions.
- **`src/skills/skill-loader.ts`** — parses markdown files with YAML
  frontmatter into `Skill` objects. Strict schema validation. Throws
  on missing `name`, missing `description`, invalid `mode`, or wrong
  `allowedTools` shape.
- **`src/skills/skill-registry.ts`** — central store. `register`,
  `unregister`, `get`, `list`, `matchPrefix`, `clear`. Source
  precedence (workspace > user > built-in) is enforced at registration
  time so the user can always override a built-in by dropping a
  same-named file in `.champ/skills/`.
- **`src/skills/variable-resolver.ts`** — substitutes `{{variable}}`
  placeholders in skill templates. Supports `{{selection}}`,
  `{{currentFile}}`, `{{language}}`, `{{userInput}}`, `{{cursorLine}}`,
  `{{date}}`, `{{branch}}`, `{{workspaceRoot}}`. Unknown placeholders
  are left intact so users notice typos rather than getting silent
  empty output.
- **`src/skills/built-in.ts`** — 8 built-in skills shipped inline:
  - `/explain` — explains the current selection (Ask mode)
  - `/test` — generates unit tests for the current file
  - `/refactor` — refactors with a user-supplied goal
  - `/review` — code review with severity-tagged checklist (Ask mode)
  - `/commit` — generates Conventional Commits message from staged diff
  - `/doc` — adds JSDoc/docstrings to the selection
  - `/fix` — fixes the diagnostic at the current cursor line
  - `/optimize` — performance review of the selection (Ask mode)
- **ChatViewProvider integration**:
  - `setSkillRegistry()` attaches a registry
  - `setSkillContext()` attaches the editor-context provider + variable
    resolver
  - `expandSkill()` intercepts `/<name>` user messages, looks them up,
    resolves variables, and replaces the literal `/<name> ...` text
    with the resolved skill template before passing to the agent
- **Extension activation**:
  - Built-in skills loaded at activation
  - Workspace skills loaded from `<workspace>/.champ/skills/*.md`
  - User skills loaded from `~/.champ/skills/*.md`
  - FileSystemWatcher on the workspace skills directory triggers a
    reload on create/change/delete
  - `buildSkillContext()` populates `selection`, `currentFile`,
    `language`, `cursorLine` from the active editor

### Tests

- 436 tests passing (up from 364, **+72 new**):
  - 11 SkillLoader tests
  - 12 SkillRegistry tests (incl. source precedence)
  - 9 VariableResolver tests
  - 33 built-in skill spot checks (8 skills × 4 invariants + 1 inventory)
  - 4 ChatViewProvider skill-invocation tests
  - +3 ChatViewProvider helper-shape changes
- Test count grows by 19.8% with no regressions in the existing 364 tests.

### Notes

- API keys still go through `Champ: Set API Key` (SecretStorage). Skills
  never need keys because they're prompt templates, not provider config.
- User-defined skills can override any built-in by dropping a same-named
  `.md` file in `.champ/skills/` (workspace) or `~/.champ/skills/` (user).
- Phase D — slash-command autocomplete dropdown in the chat input — is
  deferred to v0.1.6 to keep this release focused.

## [0.1.4] — 2026-04-06

The "YAML config" release. Adds a hierarchical, version-controlled
config file format that replaces the flat `champ.*` keys in
`settings.json`. Backward compatible — existing settings.json users
keep working unchanged.

### Added

- **`.champ/config.yaml` workspace config and `~/.champ/config.yaml`
  user config.** Both YAML files use the same schema (see
  `docs/CONFIG.md`). The workspace file is committed and shared with
  the team; the user file is personal. Workspace deep-merges over
  user, then over legacy `champ.*` settings, then over built-in
  defaults.
- **`ConfigLoader` module** (`src/config/config-loader.ts`) — pure
  parser/validator/merger with no filesystem I/O. Hand-rolled
  schema validation with clear error messages. Rejects any attempt
  to put `apiKey` in YAML (secrets stay in SecretStorage).
- **Environment variable substitution** — `${env:VAR_NAME}`
  placeholders in any config string are resolved against
  `process.env`. Unset variables are left as the literal placeholder
  so misconfigurations are visible.
- **`Champ: Generate Config File` command** — writes a starter
  `.champ/config.yaml` to the workspace root with every option
  documented and conservative defaults.
- **Hot reload on YAML save.** A FileSystemWatcher on
  `.champ/config.yaml` triggers `loadProvider()` whenever the file
  is created, modified, or deleted.
- **`docs/CONFIG.md`** — full schema reference, migration guide
  from `settings.json`, secret handling rules, validation error
  table, workspace vs user split guidance.
- **`ProviderFactory.createFromChampConfig()`** — new YAML-driven
  factory path alongside the existing `createFromConfig()`.
- **`js-yaml` dependency** (~14kb).

### Tests

- 364 tests passing (up from 340). 24 new tests:
  - 19 ConfigLoader tests covering parse, validate, merge,
    substituteEnv, withDefaults, activeProviderConfig, and the
    apiKey rejection rule
  - 5 createFromChampConfig tests covering each provider, default
    fallthrough, and the no-provider-set case

### Documentation

- New `docs/CONFIG.md` (full schema reference)

## [0.1.3] — 2026-04-06

The "anti-hallucination + close the gap" release. Adds documentation
about shipped vs pending capabilities, and closes high-priority
integration gaps plus the P0 hallucination mitigations.

### Documentation

- **Gap analysis** — assessment of which target agent features are wired
  vs built-but-unwired vs missing, with priority order for closure.
- **Model selection guide** — practical guide to picking open models for
  Champ's local agent workflow (Tier 1 / Tier 2 / Tier 0 autocomplete).
- **Hallucination mitigation notes** — analysis of why coding agents
  hallucinate and Champ's mitigation architecture (now consolidated in
  `docs/ARCHITECTURE.md`).

### Added — anti-hallucination

- **Hardened system prompt** with explicit verify-before-claim and
  no-fabrication rules, plus few-shot examples showing wrong vs correct
  responses for the canonical "create a hello world file" task. Applies
  to both prompt-based and native tool-calling providers.
- **Repo map injection** (`src/indexing/repo-map-builder.ts`) — produces
  a compact tree-sitter-style outline of the workspace's top-level
  files and symbols (function/class names, no bodies) and prepends it
  to every chat session as a grounding preamble. Cached per session,
  re-fetched on `reset()` for factual grounding.
- **Verbose `edit_file` errors** — when `old_content` doesn't match,
  the tool returns the actual file content (numbered, capped at 80
  lines) so the model can self-correct on the next turn instead of
  retrying with the same wrong snippet.

### Added — gap closure

- **Mode enforcement.** `AgentController` now accepts a mode (`agent`,
  `ask`, `manual`, `plan`, `composer`) and:
  - Restricts the tool list per mode (`ask` and `plan` block all
    write/exec tools).
  - Appends mode-specific instructions to the system prompt.
  - Mode is set via `setMode()` and pushed through from both the
    chat view dropdown and the `Champ: Toggle Mode` command.
- **`@-symbol` resolution in chat input.** `ChatViewProvider.setContextResolver()`
  attaches a `ContextResolver`. Every user message is scanned for
  `@Files(...)`, `@Folders(...)`, `@Codebase`, `@Web`, `@Git`, `@Docs(...)`,
  `@Code`, `@Symbols(...)` references and the resolved content is
  appended to the message before sending to the agent.
- **Real approval flow piped through the webview.** `ChatViewProvider`
  builds a `requestApproval` callback that posts an `approvalRequest`
  message to the webview and waits for the matching `approvalResponse`.
  The agent passes this callback to `processMessage`, which threads it
  into the tool execution context. Pending approvals are tracked by id
  in a Map so concurrent requests resolve independently.
- **Secret redaction.** `AgentController` calls `SecretScanner.scan()`
  on every tool output before storing it in conversation history. API
  keys, passwords, PEM blocks, and other secrets are replaced with
  `[REDACTED]` so they never reach the LLM on the next turn. The
  user-visible result preserves the original output for display.
- **Repo map auto-population** in `extension.ts`. The activation flow
  walks the workspace (top 200 TS/JS files, excluding `node_modules`,
  `dist`, `out`, `.git`, `test-reports`) and feeds them to
  `RepoMapBuilder` on demand. Errors are silently swallowed so a
  file-system permission issue doesn't break chat.
- **`ContextResolver` wired** in `extension.ts` and attached to the
  chat view at activation.

### Tests

- 340 tests passing (up from 313). 27 new tests covering:
  - 4 RepoMapBuilder tests (was 8 already, total 8)
  - 5 mode enforcement tests
  - 4 repo map grounding tests
  - 3 anti-hallucination directive tests
  - 3 @-symbol resolution tests
  - 3 approval flow tests
  - 2 secret redaction tests
  - 1 verbose edit_file error test
  - 2 RepoMapBuilder size cap and stability tests

## [0.1.2] — 2026-04-06

### Fixed

- **Local models can now actually use tools.** AgentController now wires
  the prompt-based-tools fallback designed in Phase 1: when the active
  provider returns `supportsToolUse() === false` (Ollama, llama.cpp,
  vLLM, or any OpenAI-compatible endpoint without native tool calling),
  the agent injects the tool catalog as XML into a system message and
  parses `<tool_call>` blocks from the response text. Tool results are
  fed back as `<tool_result>` blocks on the next user turn. Previously
  the model would just describe what to do — never actually creating
  files or running commands.
- **Agent now has system prompt instructions.** AgentController prepends
  base instructions telling the model it is "Champ, an autonomous AI
  coding assistant" and that it MUST use tools instead of describing
  actions. Without this the model would helpfully explain the steps
  but never take them.
- **`<tool_call>` XML stripped from user-visible chat output.** The
  buffered text is parsed for tool calls, then the cleaned prose (with
  XML removed) is emitted to the chat panel as a single delta.

### Added

- **`requestApproval` callback in `ProcessMessageOptions`** so the chat
  view can pipe approval prompts through the webview instead of using
  the default auto-approve.
- 4 new regression tests covering the prompt-based-tool flow:
  parsing tool calls from XML, sending tool results back, system prompt
  injection, and clean fallthrough when no tool is called.
- 313 tests passing (up from 309).

## [0.1.1] — 2026-04-06

### Fixed

- **Activation no longer crashes when an API key is missing.** Previously,
  if the user installed the extension and tried to configure llama.cpp,
  Ollama, or another provider, activation would fail because the default
  `champ.provider` was `claude` and `new Anthropic({apiKey: undefined})`
  throws synchronously. The chat view, commands, and inline completion
  weren't registered as a result, leaving the user with no UI to fix the
  problem. ClaudeProvider, OpenAIProvider, and GeminiProvider now lazy-init
  their SDK clients on first use.
- **Extension activation never returns early on provider failure.** The
  chat view, commands, status bar, and inline completion are always
  registered. Provider load failures now appear inside the chat panel as
  an actionable error instead of silently breaking everything.
- **Tools are no longer sent to providers that don't support tool calling.**
  AgentController now checks `provider.supportsToolUse()` and only passes
  tool definitions when the provider can actually use them — fixes confusing
  outputs from local models like Qwen2.5-Coder base.
- **`/v1/completions` endpoint used for autocomplete.** OpenAICompatibleProvider
  (and llama.cpp / vLLM) now hit the legacy `/v1/completions` endpoint for
  inline completion instead of wrapping the prompt in `/v1/chat/completions`.
  This matters for completion-only base models where the chat template
  produces awkward output. Falls back to chat if `/v1/completions` returns 404.
- **SSE parser handles both chat and legacy completions response shapes**
  (`choices[0].delta.content` and `choices[0].text`).

### Added

- **Status bar item** showing the active provider, click to open settings.
- **`Champ: Set API Key` command** for storing API keys in SecretStorage
  without editing JSON.
- **Hot-swap provider on settings change** — `AgentController` and
  `ChampInlineCompletionProvider` now expose `setProvider()` so the
  extension can swap providers at runtime without re-initializing.
- **Stub provider** used as a placeholder during activation; emits a
  clear "no provider configured" error in the chat instead of crashing.

### Tests

- 309 tests passing (up from 306) — added 3 regression tests for
  ClaudeProvider lazy initialization.

## [0.1.0] — 2026-04-06

### Added

Initial release covering the full 10-phase implementation:

#### Phase 1 — Provider foundations
- `LLMProvider` interface with streaming chat, streaming complete, tool use, token counting
- `ClaudeProvider` (Anthropic SDK) with tool_use streaming
- `OllamaProvider` (native `/api/chat` and `/api/generate`)
- `ProviderRegistry` with register/get/list/dispose
- `ContextWindowManager` with token-aware message truncation
- Prompt-based tool injection/parsing (XML) for models without native tool_use
- `MetricsCollector` tracking latency, tokens, agent steps, tool calls, failures
- `SystemPromptBuilder` with base prompt + 5 mode appends + rules injection

#### Phase 2 — Tool system
- `ToolRegistry` with approval flow and error handling
- File tools: `read_file`, `edit_file`, `create_file`, `delete_file`, `list_directory`
- Search tools: `grep_search` (bundled ripgrep), `file_search` (findFiles)
- Terminal tool: `run_terminal_cmd` with spawn, timeout, sandbox, progress streaming
- `CommandSandbox` blocking `rm -rf /`, `curl|bash`, sudo, etc.
- `SecretScanner` redacting AWS/Anthropic/OpenAI/GitHub/Google/Slack keys and passwords
- `AgentController` single-agent loop with iteration limit and event emission
- `resolveInWorkspace` path traversal protection shared by all file tools

#### Phase 3 — Multi-agent orchestration
- `Agent` interface + `SharedMemory` with state, outputs, and message mailboxes
- `AgentOrchestrator` with DAG execution, retry, and conditional branching (`retryFrom`)
- `PlannerAgent` (LLM-based structured plan generation)
- `CodeAgent` (LLM-based diff generation from plan + context)
- `ReviewerAgent` (LLM-based approval/rejection with issue list)
- `ValidatorAgent` (runs lint/typecheck/tests via ToolRegistry)
- `ContextAgent` (reads plan-targeted files into ContextChunks)
- `FileAgent` (parses uploaded files into ContextChunks)

#### Phase 4 — Multi-provider
- `OpenAIProvider` with streaming tool call accumulation
- `OpenAICompatibleProvider` generic SSE client (base for vLLM, llama.cpp)
- `GeminiProvider` with function calling + images
- `LlamaCppProvider` and `VLLMProvider` thin wrappers
- `ModelRouter` routing completion/chat/embedding tasks to different providers

#### Phase 5 — Inline autocomplete
- `ChampInlineCompletionProvider` with microtask coalescing and FIM prompting

#### Phase 6 — Codebase indexing
- `ChunkingService` regex-based TS/JS function+class extraction with sliding window fallback
- `VectorStore` in-memory with L2 distance KNN search

#### Phase 7 — Composer + File upload
- `ComposerController` Plan→Diff→Apply with per-file approval and git integration
- `FileUploadService` file type detection, chunking, session memory

#### Phase 8 — Checkpoints + Auto-fix + @-symbols
- `CheckpointManager` shadow-copy snapshot/restore
- `AutoFixService` LSP diagnostics fix loop with 3-iteration cap
- `ContextResolver` @-symbol parsing and resolution with autocomplete suggestions

#### Phase 9 — MCP + Rules
- `MCPClientManager` lifecycle management for Model Context Protocol servers
- `RulesEngine` project/user/team rules with glob-based auto-attach

#### Phase 10 — VS Code integration
- Webview message protocol with discriminated unions and type guards
- `ProviderFactory` reading VS Code config + SecretStorage
- `ChatViewProvider` WebviewViewProvider with streaming delta forwarding
- Vanilla JS chat UI with mode switcher, streaming cursor, tool cards
- Full `extension.ts` activation: providers, tools, agent, chat view, inline completion, commands, config watcher

### Development infrastructure
- vitest unit + integration test setup with VS Code API mock
- husky pre-commit hook (lint-staged + typecheck)
- husky post-commit hook generating per-commit JSON test reports
- esbuild extension bundle (596 KB production)
- 306 tests across 44 test files, 100% passing, 0 TypeScript errors

### Documentation
- `README.md` — marketplace listing and quickstart
- `GROUND_RULES.md` — TDD policy and test automation
- `docs/ARCHITECTURE.md` — 795 lines, full system design
- `docs/SYSTEM_PROMPTS.md` — 640 lines, every prompt
- `docs/API_REFERENCE.md` — 1741 lines, all TypeScript interfaces
- `docs/IMPLEMENTATION_ROADMAP.md` — 730 lines, 10-phase plan
- `docs/SETUP_GUIDE.md` — 675 lines, developer setup
- `docs/USER_GUIDE.md` — end-user usage walkthrough
- `docs/PUBLISHING.md` — step-by-step marketplace publishing
