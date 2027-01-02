# Champ (`hellodk/champ`) — Repository Instructions for GitHub Agents

Champ is a TypeScript AI coding agent for **VS Code** (`dist/extension.js` + `webview-ui/`) and the **terminal (`champ` CLI)** (`dist/cli.js`).

## Runtime & Package Manager

- **Node.js:** Use the version pinned in `.nvmrc` (`22.13.1`, `>=20` required).
- **Package manager:** Always use **`pnpm`** (never `npm` or `yarn`). Lockfile is `pnpm-lock.yaml`; install with `pnpm install --frozen-lockfile`.

## Core Commands

- Type check: `pnpm run check-types` (`tsc --noEmit`)
- Lint: `pnpm run lint` (`eslint src/ test/ --ext .ts,.tsx`)
- Build webview assets: `pnpm run build:webview`
- Full compile: `pnpm run compile` (`check-types` + `esbuild.mjs` + `build:webview`)
- Unit tests: `pnpm run test:unit` (runs `vitest.config.ts` and `webview-ui/vitest.config.ts`; run a single file fast with `pnpm exec vitest run <path> --config vitest.config.ts`)
- Integration tests: `pnpm run test:integration` (`vitest.integration.config.ts`)
- E2E tests: `pnpm run test:e2e` (`vitest.e2e.config.ts`)

## Key Project Structure

- `src/agent/` — Agent controller, tool-calling loop, delegation, multi-agent team runner
- `src/agent/agents/` — Champ's own internal agent implementations (`code-agent.ts`, `planner-agent.ts`, `reviewer-agent.ts`, etc.)
- `src/safety/`, `src/policy/`, `src/tools/` — Approval-gated tool execution, safety rules, policy engine
- `src/tui/` — Terminal UI (Ink / React)
- `src/extension.ts` & `webview-ui/` — VS Code extension host and Preact/React webview UI
- `test/` — `unit/`, `integration/`, `e2e/`, `eval/`, and `test/__mocks__/vscode.ts`
- `.github/workflows/ci.yml` — Required CI gates (`lint`, `typecheck`, `unit-tests`, `integration-tests`, `e2e-tests`, `supply-chain`)

## Git & CI (integration branch)

- **Integrate on `develop`**; **`master`** is release-only. Branch `feat/*` / `fix/*` from `develop`; open PRs with **base `develop`** (see [docs/INTEGRATION_BRANCH_CI.md](../docs/INTEGRATION_BRANCH_CI.md)).
- **Topic-branch pushes do not run GitHub CI** — only PRs and pushes to `develop` / `master`. Do not expect a full matrix on every push.
- **macOS** runs on PRs only with label **`ci:full-platform`**, `workflow_dispatch`, or nightly `full-platform.yml` — not on every PR (90m timeout).
- Local push: pre-push CI **disabled by default** (`CHAMP_ENABLE_PRE_PUSH=1` to opt in). Full parity: `pnpm run test:ci:local`; path-scoped: `pnpm run test:ci:scoped`. Use targeted `vitest run <file>` / `cargo test` while iterating.
- CI failure: fix the **PR head branch**; Actions run title shows `head → base`.

## Guardrails

- Keep changes minimal and scoped to the assigned task.
- Never commit secrets, `.env` files, build artifacts (`dist/`, `*.vsix`, `*.tgz`), or `.champ/config.yaml`.
- Preserve existing safety and tool-approval checks in `src/safety/`, `src/policy/`, and `src/tools/`.
- Follow Conventional Commits (`feat:`, `fix:`, `refactor:`, `test:`, `docs:`, `chore:`) because `.github/workflows/release.yml` derives semver bumps from commit subjects on `master`.
- Before finishing any code change, run `pnpm run check-types`, `pnpm run lint`, and the relevant Vitest test file(s).
