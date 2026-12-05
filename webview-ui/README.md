# Webview UI Ownership & Build Boundary

## Source vs. Build Artifacts

- **`webview-ui/src/`** (authoritative TypeScript/Preact source):
  - Feature panels (`AgentGraphPanel`, `DiffOverlayPanel`, `McpMarketplacePanel`, `MemoryPanel`, `RulesEditorPanel`, `TeamBuilderPanel`).
  - Shared DOM helpers migrated out of legacy JS (such as `bash-run-button.ts`).
  - Built via `node esbuild.webview.mjs --production` → `webview-ui/dist/components.js` (`window.ChampPanels`).
- **`webview-ui/static/`** (legacy chat shell source):
  - `main.js`, `main.css`, and `workflow.css` are maintained here and copied verbatim to `webview-ui/dist/` by `node scripts/copy-assets.mjs`.
  - New UI behavior belongs in `webview-ui/src/`, not duplicated in `webview-ui/static/main.js`.
- **`webview-ui/dist/`** (generated output):
  - Never hand-edit files in `webview-ui/dist/`. Run `pnpm run build:webview` after any edit to `webview-ui/src/` or `webview-ui/static/`.
  - `test/unit/webview/build-sync.test.ts` fails if `webview-ui/dist/` diverges from source or if duplicated `bash-run-button` DOM code reappears in `main.js`.
