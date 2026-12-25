# Champ Architecture

Champ's primary terminal and headless runtime is the native Rust CLI in `cli-rs/`. The VS Code extension remains a TypeScript host and webview integration; its local `dist/cli.js` bundle is a legacy development/test artifact, not the installed headless CLI.

## Runtime map

```text
Rust CLI (`cli-rs/src/main.rs`)
  ├─ argument/config/policy resolution
  ├─ agent loop, providers, context compaction, tool lifecycle
  ├─ native TUI (`cli-rs/src/tui/`) or RPC/server interfaces
  ├─ workspace tools and session storage
  └─ security, audit, verification, LSP and MCP clients

VS Code extension (`src/extension.ts`)
  ├─ VS Code commands, editor integrations and extension lifecycle
  └─ Webview UI (`webview-ui/`) over the extension message protocol
```

`CHAMP_USE_TS_CLI` delegation is unsupported by the Rust executable. Do not treat the TypeScript CLI bundle as a fallback runtime.

## Rust module map

| Area | Implementation |
|---|---|
| CLI and entrypoint | `cli-rs/src/main.rs`, `args.rs`, command modules |
| Agent loop and tools | `agent/mod.rs`, `agent/tools.rs`, `agent/tool_lifecycle.rs` |
| Permissions and policy | `policy_cmd.rs`, `allowlist.rs`, `agent/runtime_lifecycle.rs` |
| Providers and context | `agent/providers/`, `agent/compaction.rs`, `llm.rs` |
| Workspace safety | `security.rs`, `agent/contained_fs.rs`, `agent/sandbox.rs`, `agent/tool_preview.rs` |
| Audit and diagnostics | `audit_log.rs`, `diag_log.rs`, `doctor_cmd.rs` |
| Sessions | `session.rs`, `session_log.rs` |
| LSP and MCP | `lsp_manager.rs`, `mcp_client.rs`, `mcp_server.rs` |
| Native TUI | `tui/`, `tui_app.rs` |

Rust safety controls are implemented in the listed Rust modules. The command classifier in `agent/sandbox.rs` is a UX guard rail, not a security boundary; OS isolation and policy enforcement are separate controls. See [`SANDBOX.md`](SANDBOX.md) and [`SECURITY_POSITIONING.md`](SECURITY_POSITIONING.md) for their limits and status.

## Agent execution

A turn resolves the configured provider and permission policy, builds bounded context, requests model output, and dispatches tool calls through the policy and tool lifecycle. Mutating tools are previewed before approval where policy requires it. Tool output is bounded and screened before it is returned to the model or surfaced in the UI. Compaction stores summaries as user-context messages and preserves structured task facts within explicit limits.

Workspace file operations use validated paths and no-follow filesystem operations where supported. Session files are stored as JSONL under the effective local state directory's `.champ/sessions/` directory. LSP uses the Rust JSON-RPC manager; MCP transports are implemented by the Rust MCP client/server modules.

## Legacy TypeScript extension and development bundle

The TypeScript sources under `src/` and `webview-ui/` support the VS Code extension and extension-development workflows. A local `dist/cli.js` may be built for development or compatibility tests, but it is not the Rust headless runtime and is not the globally installed `champ` executable. TypeScript-only capabilities must not be described as Rust CLI capabilities unless they are implemented and tested in `cli-rs/`.

## Browser adapters

The extension's browser tooling lives in the TypeScript extension tree and defaults to vendor-neutral W3C WebDriver with optional adapters (`playwright`, `cdp`, `remote`) selected via `CHAMP_BROWSER_PROTOCOL`. Its adapter details and packaging constraints are documented in [`TOOLS_REFERENCE.md`](TOOLS_REFERENCE.md); they are not part of the Rust CLI architecture described here.
