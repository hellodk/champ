# Champ User Guide

Complete guide for the **Champ VS Code extension** and the **headless `champ` CLI**. The extension needs VS Code 1.95+ (its embedded Node is used); running `champ` directly needs Node.js 20+ (`engines.node` in `package.json`). No root access is needed.

## Index

1. [Installation](#installation)
2. [Provider Setup](#provider-setup)
3. [VS Code Extension](#vs-code-extension)
4. [Headless CLI](#headless-cli)
5. [Skills & Project Rules](#skills--project-rules)
6. [Agent Teams & Custom Agents](#agent-teams--custom-agents)
7. [MCP Servers](#mcp-servers)
8. [Keyboard Shortcuts](#keyboard-shortcuts)
9. [Choosing tools (LSP, search, MCP)](#choosing-tools-lsp-search-mcp)
10. [Troubleshooting](#troubleshooting)

---

## Installation

### Champ CLI (Linux / macOS rootless one-liner)

Requires `node >= 20`, `corepack`, and `git` (installs into `~/.local`, safe to re-run to upgrade):

```bash
tmp=$(mktemp -d) && prefix="${CHAMP_PREFIX:-$HOME/.local}" && git clone --depth 1 https://github.com/hellodk/champ.git "$tmp/champ" && (cd "$tmp/champ" && corepack pnpm install --frozen-lockfile --ignore-scripts && node esbuild.mjs --production && corepack pnpm pack --pack-destination .) && PATH="$prefix/bin:$PATH" corepack pnpm add -g --global-dir "$prefix/pnpm-global" --global-bin-dir "$prefix/bin" "$tmp/champ"/champ-*.tgz && rm -rf "$tmp" && export PATH="$prefix/bin:$PATH" && hash -r && champ --version
```

Add `~/.local/bin` to `~/.bashrc` or `~/.zshrc` if not already on your `PATH`:

```bash
export PATH="$HOME/.local/bin:$PATH"
```

Updating an existing global install:

```bash
champ update                             # update global CLI installation from upstream git
champ update --check                     # check for a newer version/commit without installing
champ update --force --ref <branch/tag>  # force reinstall from a specific branch or tag
```

From an existing checkout:

- **Store link**: `pnpm link --global` (after `node esbuild.mjs`) for local development.
- **Tarball**: `node esbuild.mjs --production && pnpm pack --pack-destination . && pnpm add -g --global-dir "$prefix/pnpm-global" --global-bin-dir "$prefix/bin" ./champ-<version>.tgz`.
- **No install**: `node dist/cli.js --cwd /path/to/project -y "List the files"`.

### VS Code Extension

- From VSIX: `code --install-extension champ-<version>.vsix` (or `Extensions: Install from VSIX...`).
- From a local checkout: `scripts/champ install` (latest GitHub release) or `scripts/champ install build` (local build).
- From source: `pnpm install && pnpm run compile && pnpm dlx @vscode/vsce package --no-dependencies`.

---

## Provider Setup

Run the interactive wizard — **no YAML hand-editing required**:

```bash
champ setup
```

In VS Code, first-run opens the 4-step **Onboarding** wizard (inference source with localhost detection, provider verification, model selection with capability facts, and security profile) or run **`Champ: Configure Provider`** (`Ctrl+Shift+P` / `Cmd+Shift+P`). The in-webview **Settings** gear panel renders the same shared `SETTINGS_REGISTRY` categories, search, inline editing, validation, and restart hints as the TUI Settings screen.

Both store endpoints in `~/.champ/providers.json` (permissions `0600`) and keep secrets out of JSON:

- **CLI secrets**: stored in OS keyring (`security` on macOS, `secret-tool` on Linux with D-Bus) with environment variable fallback (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY`, `OLLAMA_API_KEY`, `LLAMACPP_API_KEY`, `VLLM_API_KEY`, `OPENAI_COMPATIBLE_API_KEY`).
- **VS Code secrets**: the extension uses `SharedCredentialStore`, which reads the OS keyring first (same logical ref IDs as the CLI), then falls back to encrypted `SecretStorage` (`champ.<provider>.apiKey`). Keys entered during VS Code onboarding are saved directly to `SecretStorage` and are never written to YAML or returned to webview state.

### Local-first setup (Ollama)

Champ can be used without a cloud API key. Start a local Ollama service, make
sure at least one model is available, then run the setup wizard:

```bash
ollama serve
ollama list
champ setup
```

In the CLI source picker, press **Enter** to select **Local** (or choose it
explicitly). Select Ollama, use `http://localhost:11434` when prompted for the
local endpoint URL, and choose a model reported by `ollama list`. Verify the
saved endpoint with:

```bash
champ provider list
champ config doctor
```

The wizard stores endpoint metadata in `~/.champ/providers.json`; credentials
are stored through the configured secret store, not printed in the terminal.

### Managing endpoints & models

An **endpoint** is a provider plus its base URL and discovered model list. Endpoints live in `~/.champ/providers.json` (mode `0600`); API keys are stored in the OS keyring or in environment variables, never in that file (see above). Adding a new model means adding or refreshing an endpoint, then selecting a model id from it.

```bash
champ setup                                  # guided setup (alias: champ provider add)
champ provider list                          # list endpoints (keys never printed)
champ provider edit <id> | remove <id>       # manage an existing endpoint
champ provider test <id> [--inference]       # connectivity/auth; --inference also runs a 1-token request
champ provider discover <id>                 # refresh one endpoint's models from /v1/models or /api/tags
champ models [refresh] [--endpoint <id>]     # list or refresh models as <endpoint-id>/<model-id>
champ config show                            # effective settings from both stores, redacted
champ config set <key> <value>                # typed, atomic edit of ~/.champ/config.yaml
champ config edit                            # open ~/.champ/config.yaml in $EDITOR
champ config validate                        # report configuration problems (exit 1 on errors)
champ config doctor                          # check endpoints, assignments and credentials
champ config export --redact                 # machine-readable snapshot (flag required)
champ config migrate [--dry-run]             # import URLs/models from ~/.champ/config.yaml
```

### Selecting a model

`champ models` prints selectable ids such as `ep_1234/qwen2.5-coder`. Pass that exact string to the selection commands:

```bash
champ model use <id>/<model>                  # pin the exact global default
champ model use <id>/<model> --workspace      # write <workspace>/.champ/provider.json instead
champ model assign <task> <id>/<model>        # assign a model to a task
champ model smart [--preference quality|balanced|fast]  # clear the pin, keep SmartRoute in scope
champ model scope endpoint <id>               # only this endpoint is eligible
champ model scope pool <pool-id>              # only pool members are eligible
champ model scope global [--allow-cloud]      # opt in to global routing; cloud is excluded by default
champ model pool add <name> <id,id,...>        # create an explicit endpoint pool
champ model failover on [--max-attempts 2]     # opt in to bounded, safe failover
champ model failover off                       # disable automatic failover
champ models --details                        # show pin, evidence, context and runtime status
champ config routing auto                     # routing mode: auto | manual
```

`<task>` is one of `default`, `coding`, `chat`, `completion`, `embedding`. In `auto` mode, routing rules and capability/context matching choose among the discovered models; `manual` mode uses only explicit assignments and the default.

Pinned selections always win. SmartRoute only moves across endpoint boundaries inside the selected scope, and global cloud routing requires the explicit `--allow-cloud` opt-in. `/route` prints the last canonical decision, including scope, source, exclusions and alternatives; the extension writes the same structured event to the **Champ Routing** output channel.

For a single run, override without changing any stored config:

```bash
champ --provider <name> --base-url <url> --model <model> "task"
```

Selection precedence, highest first: CLI flags → workspace `.champ/provider.json` → `~/.champ/providers.json` assignments → defaults.

In VS Code, **`Champ: Configure Provider`** manages endpoints. The chat footer's model dropdown runs `champ.setActiveModel`, which writes the `default` task assignment to `~/.champ/providers.json` — the same registry the CLI reads. `~/.champ/config.yaml` is only a legacy migration source and is no longer written by model selection.

### Local backend quick commands

- **Ollama**: `ollama serve`, then `ollama pull qwen3:8b` and `ollama pull qwen2.5-coder:1.5b` (autocomplete) / `nomic-embed-text` (embeddings). Default URL: `http://localhost:11434`.
- **llama.cpp**: `./llama-server -m <model>.gguf --port 8080 --ctx-size 16384`. Default URL: `http://localhost:8080/v1`.
- **vLLM / OpenAI-compatible (MLX, LM Studio)**: default ports `8000` / `8080` with `/v1`.

---

## VS Code Extension

Open the **Champ** Activity Bar sidebar (chat toolbar with mode selector & New Chat, message stream with inline tool cards, textarea with `Cmd/Ctrl + Enter` to send).

### Modes

Switch modes from the dropdown or `Cmd/Ctrl + Shift + M`:

- **Agent** _(default)_: autonomous multi-step tool loop with approval for writes/commands.
- **Ask**: read-only Q&A (`read_file`, `list_directory`, `grep_search`, `file_search`, `codebase_search`).
- **Manual**: prompts before every single action.
- **Plan**: read-only research that produces a structured step-by-step plan.
- **Composer**: multi-file Plan → Diff → Apply workflow with git integration.

### Tools & Safety

Built-in tools in VS Code cover file I/O (`read_file`, `edit_file`, `apply_hunks`, `create_file`, `delete_file`, `list_directory`), search (`grep_search`, `file_search`, `codebase_search`, `web_search`), shell/git/web/browser (`run_terminal_cmd`, `run_tests`, `git`, `fetch_url`, `browser`), **language server** navigation (`lsp_*`, `wait_for_diagnostics` — live VS Code language extensions in the IDE), **background shells** (`list_terminal_jobs`, `read_terminal_job`, `kill_terminal_job` with `run_terminal_cmd` `background: true`), SSH (`remote_run_terminal_cmd`; `remote_edit_file` is not yet registered until SFTP transport is implemented), diagrams/docs (`generate_diagram`, `generate_doc`), delegation (`delegate_task`), and MCP (`mcp_<server>_<tool>`). The CLI and TUI expose the same non-SSH built-ins, including the headless LSP pool and job tools (SSH requires the extension's connection pool).

When to use **grep/search vs LSP** is summarized in [Architecture — Extensibility integration matrix](ARCHITECTURE.md#extensibility-integration-matrix-c1).

Permission profiles are an operator-set security floor: `read-only` denies every state-changing tool, `supervised` prompts for them, and `autonomous` allows them without a prompt. The profile comes from `--permission-profile`, `agent.permissionProfile`, `CHAMP_PERMISSION_PROFILE`, then `--yes`/`agent.yoloMode`, in that order. An explicit profile cannot be weakened by model output, project policy, or a sub-agent. Terminal execution passes through `CommandSandbox`, outbound tool results pass through `SecretScanner` + `PromptGuard`, and file paths are symlink-guarded.

### @-Context Symbols, Autocomplete, Diffs & Checkpoints

- **@-mentions**: `@Files(path)`, `@Folders(path)`, `@Code` (selection), `@Symbols(name)`, `@Codebase` (RAG vector search), `@Web` (Brave Search via `Champ: Set Brave API Key`), `@Git` (`diff`/`log`), `@Terminal`, `@GitBlame`, `@TestFor`, `@PR(123)`, `@Issue(456)`, `@Docs`, `@MCP(server:uri)`.
- **Inline autocomplete**: ghost text after typing pauses (`autocomplete.debounceMs`); `Tab` accepts, `Esc` rejects.
- **Hunk diff overlay**: CodeLens + gutter markers to accept/reject individual edits.
- **Checkpoints & Sessions**: `Champ: Save Checkpoint` / `Champ: Restore Checkpoint` snapshot files independently of git; `MemoryBank` (`.champ/memory.json`) tracks pinned and recent session facts; `AgentManager` provides tabbed parallel sessions with status indicators.

---

## Headless CLI

```bash
champ "<task>"                             # one-shot run
champ -y "Fix the tests"                   # auto-approve writes
champ --commit "Fix the tests"             # commit agent-touched files after a successful turn
champ --json "Summarize the repo"          # emit structured JSONL events on stdout
champ --rpc                                # newline-delimited JSON-RPC server on stdin/stdout
champ doctor                               # run runtime, provider, index, git, browser & isolation checks
champ                                      # full-screen TUI (when stdin is a terminal)
champ --tui                                # force the full-screen TUI
champ --repl                               # line REPL instead of the TUI (even with piped input)
echo "Explain src/cli.ts" | champ          # read prompt from stdin (same as `champ -`)
champ --session <id> "Continue task"       # create/resume append-only JSONL session
champ --sessions                           # list workspace sessions
champ index                                # semantic index status (default)
champ index --status                       # same, explicitly
champ index --rebuild                      # force a full rebuild
champ index --clear                        # delete vectors and manifest
champ index --watch                        # rebuild when content hashes change
```

Key flags: `--cwd <dir>`, `--provider <name>`, `--base-url <url>`, `--model <id>`, `--api-key <key>`, `--permission-profile <read-only|supervised|autonomous>`, `--max-iter <n>`, `--theme <dark|light>`, `--skill <name>`, `--file <path>`, `--list-skills`, `--no-skills`, `--embedding-model <id>`, `--embedding-provider <name>`, `-h`/`--help`, `-v`/`--version`.

The TUI consolidates navigation into 4 primary tabs (`Chat`, `Tasks`, `Models`, `Settings`) with sub-views (`Chat`: Chat · Plan · Context · Usage · Review; `Tasks`: Tasks · Sessions; `Settings`: Models · Settings · MCP · Help). Press `Tab` to cycle primary tabs, `[` / `]` (or `Ctrl+Left` / `Ctrl+Right`, or `Ctrl+P` palette) to switch sub-views, `Esc` to return to Chat or dismiss completion, `Ctrl-C` to abort a turn or exit, and `A` on the Models screen to add an endpoint. On wide terminals (120+ columns, 28+ rows), a live right-side workspace context rail shows workspace, active model/provider, route, permission profile, context %, tasks, MCP health, and changed files; on narrower or shorter terminals it collapses cleanly while keeping details accessible via `Ctrl-E`. In Chat, typing `/` opens a command popup (`↑↓` select, `Tab`/`Enter` accept, `Esc` dismiss); `PgUp`/`PgDn` scroll lists and transcripts, `Ctrl-E` expands typed tool cards or latest activity groups, and `Up`/`Down` recall prompt history when the input is not empty. Settings actions: `Space`/`Enter`/`S` edit inline, `/` search, `A` toggle advanced keys, `I` open the config in `$EDITOR`, `V` validate, `D` diagnostics, `E` redacted export. Sessions: `↑↓`/`PgUp`/`PgDn` select, `Enter` resume. Review: `↑↓`/`PgUp`/`PgDn` select, `A` accept, `R` reject.

Drag inside the Session panel to select transcript text; releasing the drag copies the selection. `Ctrl+Shift+C` copies an active selection in terminals that pass the shortcut through; terminals that consume it can use copy-on-release. Copies go to the local clipboard helper (`pbcopy`, `wl-copy`, `xclip`) when one is available, and over OSC 52 (DCS-wrapped in tmux/screen) for SSH, tmux, screen or other remote sessions. Mouse capture is on by default (wheel scroll, drag-to-select transcript text, click the command popup near the bottom to run the highlighted slash command). Set `CHAMP_TUI_MOUSE=0` to disable it and keep the terminal’s native selection behavior.

REPL and TUI commands: `/skills`, `/<skill> [args]`, `/session`, `/sessions`, `/checkpoint [label]`, `/compact`, `/help`, `/exit`. `/models` is an alias for `/model`. `champ review list` (or the TUI Review screen) inspects edits recorded after each turn; `accept` keeps them, `reject` restores the previous file contents.

Tools: all non-SSH built-ins are available in the CLI, including terminal (with **background jobs** via `run_terminal_cmd` `background: true` and `.champ/jobs/`), git, browser, fetch, web search, codebase search, tests, docs, `apply_hunks`, delegation, and **headless LSP** (`lsp_*`, `wait_for_diagnostics`) when language servers are on `PATH` or configured in `.champ/lsp.yaml`. MCP servers from `mcp.servers` are connected at startup and their tools appear as `mcp_<server>_<tool>`. `web_search` needs `BRAVE_API_KEY` in the environment or the `brave-search-api-key` OS keyring entry.

Semantic RAG: `codebase_search` uses the same embedding index as the extension. An endpoint with an `embedding` model (or `indexing.embeddingModel` in `~/.champ/config.yaml` / `--embedding-model`) enables vector search; the index is initialized lazily on the first semantic query and `[rag] …` diagnostics go to `stderr`. Without an embedding model the tool falls back to ripgrep keyword search.

Index freshness is content-addressed. The manifest beside the vector cache (`~/.champ/index/<workspace-hash>.idx.manifest.json`, or under `CHAMP_HOME`) records the embedding model id, ignore-pattern fingerprint, per-file SHA256, size and chunk count. Touching a file or moving the cache does not invalidate it; a same-size edit with an unchanged mtime does. `champ index --status` prints the model, file/chunk counts, last indexed time (IST) and the exact stale reason. `champ index --clear` removes both the cache and manifest. `champ index --watch` polls content hashes and rebuilds only when the manifest reports a change; stop it with `Ctrl-C`.

Contracts: replies write to `stdout`; traces, prompts, and warnings write to `stderr`. Non-interactive runs deny approval-required actions unless `--permission-profile autonomous` or `--yes` selects auto-approval. Exit codes: `0` success, `1` runtime/provider failure, `2` usage/config error, `130` aborted (`SIGINT`).

---

## Skills & Project Rules

### Skills (`.champ/skills/*.md` and `~/.champ/skills/*.md`)

Precedence: **workspace > user > built-in**. 8 built-ins ship out of the box: `/explain`, `/test`, `/refactor`, `/review`, `/commit`, `/doc`, `/fix`, `/optimize`.

```markdown
---
name: api-check
description: Review API handler validation and error codes
mode: ask
allowedTools: [read_file, grep_search]
---

Inspect `{{currentFile}}` ({{language}}). Focus on: {{userInput}}
```

Template variables: `{{userInput}}`, `{{workspaceRoot}}`, `{{date}}`, `{{currentFile}}`, `{{language}}`, `{{selection}}`, `{{cursorLine}}`, `{{branch}}`. Unknown `{{vars}}` are preserved literally.

CLI notes: editor-only variables (`{{selection}}`, `{{cursorLine}}`) resolve to empty strings (pass `--file <path>` for `{{currentFile}}`/`{{language}}`); `/fix` expects editor diagnostics.

### Project Rules (`.champ/rules/*.md`)

```markdown
---
name: ts-strict
type: auto-attached # always | auto-attached | agent-requested
glob: "src/**/*.ts"
---

Prefer composition and early returns.
```

Global `userRules` in `~/.champ/config.yaml` apply alongside `always` and matching `auto-attached` rules.

---

## Agent Teams & Custom Agents

### Custom Agents (`.champ/agents/*.md`)

Define reusable agents with YAML frontmatter (`name`, `role`, optional `outputKey`). Loaded automatically at startup and runnable via `Champ: Run Multi-Agent Workflow` or file-save `triggers:` in config.

### Agent Teams (`.champ/teams/*.yaml`)

Create from template (`DevOps Platform`, `Fullstack Feature`, `Code Review`, `Incident Response`) via **`Champ: Create Team from Template`** or run via **`Champ: Run Agent Team`**:

- Top-level keys: `name`, `description`, `version`, `defaults` (`model`, `maxTokens`, `temperature`), `execution` (`maxParallel`, `totalTokenBudget`, `timeoutSeconds`, `retries`, `checkpoints`, `mode: auto | safe | supervised`), and `agents[]`.
- Agent fields: `id`, `name`, `role`, `agentRole: coordinator | specialist` (optional, defaults to `specialist`), `systemPrompt` (supports `{{outputKey}}` / `{{key.path}}`), `dependsOn`, `condition` (`== null`, `!= null`, `== true`, `== false`), `tools`, `model`, `maxTokens`, `outputKey`, `outputFormat: text | json | files`, `selfCritique`.
- Anti-hallucination protocol: agents unable to proceed respond with `BLOCKED: <reason>` (surfaced for Skip/Retry), wrap output in `<reasoning>...</reasoning><output>...</output>`, and can spawn dynamic helpers via `SPAWN:`.

Built-in DevOps workflows under `.champ/teams/devops-*.yaml`: Daily Standup (`devops-standup`), Task Routing (`devops-task-routing`), Incident Response (`devops-incident-response`, SEV1–SEV4), and Deployment/PR Review (`devops-deployment-review`).

### Task Board

`champ board list [status] | add "<title>" [description] | move <id> <status> | assign <id> <name> | remove <id>` maintains a Kanban board with `todo`, `in_progress`, `blocked` and `done` columns. State is stored atomically at `.champ/board.json`; set `CHAMP_BOARD_FILE` to relocate it. `--json` emits one JSON object/array on stdout.

---

## MCP Servers

Configure stdio/SSE servers in `~/.champ/config.yaml` under `mcp.servers` (`name`, `command`, `args`, `env: { KEY: "${env:KEY}" }`). Discovered tools appear as `mcp_<server>_<tool>`. Manage connections from the chat footer MCP panel or `Champ: Reload MCP Server`.

The CLI/TUI read the same `mcp.servers` list at startup. `${{ secrets.KEY }}` tokens in `env` resolve from environment variables first, then the OS keyring; a failed server logs `[mcp] <name>: ...` to stderr and does not block the other tools.

---

## Choosing tools (LSP, search, MCP)

Use the [extensibility integration matrix](ARCHITECTURE.md#extensibility-integration-matrix-c1) when picking tools:

- **Exploratory lookup** → `codebase_search` / `grep_search` (tolerant of stale indexes).
- **Authoritative navigation** → `lsp_definition` / `lsp_references` (IDE: VS Code language extensions; CLI/TUI: `.champ/lsp.yaml` pool).
- **After edits** → `wait_for_diagnostics` or `lsp_diagnostics` instead of re-grepping for type errors.
- **Long-running commands** → `run_terminal_cmd` with `background: true`, then `read_terminal_job`.
- **External systems** → MCP servers instead of ad-hoc shell curls.

---

## Keyboard Shortcuts

| Action                        | Shortcut                      |
| ----------------------------- | ----------------------------- |
| Toggle Mode                   | `Cmd/Ctrl + Shift + M`        |
| Inline Edit                   | `Cmd/Ctrl + K Cmd/Ctrl + I`   |
| Send Chat Message             | `Cmd/Ctrl + Enter` (in input) |
| Accept / Dismiss Autocomplete | `Tab` / `Esc`                 |

---

## Troubleshooting

- **`champ: command not found`**: run `export PATH="$HOME/.local/bin:$PATH"` (or add your `pnpm bin --global` directory to `PATH`) and run `champ doctor`.
- **`Cannot find module dist/cli.js`**: run `node esbuild.mjs`.
- **`no provider configured`**: run `champ setup`, migrate with `champ config migrate`, or pass `--provider`/`--base-url`.
- **Unreachable endpoint / 401**: run `champ provider test <id>`; check `baseUrl` (include `/v1` for OpenAI-compatible/vLLM/llama.cpp) and keyring/env credentials.
- **Model talks instead of calling tools**: ensure you selected an **Instruct** model ($\ge$7B for tool calling), not a base/tiny completion model (see [CONFIG.md](CONFIG.md#model-selection--hardware-guide)).
- **Tool calls repeat endlessly**: set `supportsTools: false` on endpoints that advertise tool schemas without compliant `tool_calls`.
- **Extension logs**: check VS Code **Output → Champ** or `Developer: Toggle Developer Tools`.
