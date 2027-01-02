# Integration branch, CI tiers, and agent workflow

This repo is moving to **GitFlow-lite**: day-to-day work merges into **`develop`**; **`master`** stays the **release** line (semver + `release.yml`).

## Branch roles

| Branch | Who pushes | Purpose |
|--------|------------|---------|
| `feat/*`, `fix/*`, … | Developers & coding agents | Short-lived topic branches |
| **`develop`** | **No direct pushes** (PR only) | Integration; must stay green for merge |
| **`master`** | Release automation + hotfix PRs | Shippable history; version bumps |

**Agents:** open PRs with **base = `develop`**, never commit directly to `develop` or `master`.

Remote **`develop`** exists (created from `master`; default branch is **`develop`**). New PRs should target `develop` automatically.

Maintain in GitHub **Settings → Branches**: require PR + status checks on **`develop`** (exclude optional `macOS validation` from required unless policy changes).

## CI philosophy (avoid “build everything on every push”)

### What runs where

| Event | GitHub Actions | macOS ARM |
|-------|----------------|-----------|
| Push to `feat/*` | **Nothing** (by design) | — |
| PR → `develop` | **Tier A** path-scoped checks | **Opt-in** only (`ci:full-platform` label) |
| Push to `develop` | **Tier B** integration (Linux + Windows matrix) | Nightly / label / dispatch |
| Push to `master` | Same as Tier B + release workflow | `full-platform.yml` schedule |
| Local `git push` | **No pre-push CI by default** (opt-in: `CHAMP_ENABLE_PRE_PUSH=1`) | Path-scoped when enabled |

Routine PR CI is already **Linux + Windows** only; **macOS validation** runs when `needs.changes.outputs.full_platform == 'true'` (label `ci:full-platform`, `workflow_dispatch`, or nightly `full-platform.yml`). See `.github/workflows/ci.yml`.

### Tier A — PR (fast, culprit = head branch)

- `dorny/paths-filter` skips unrelated jobs on PRs.
- Concurrency **cancels** stale runs on the same PR (`cancel-in-progress` for non-`master`/`develop` refs).
- Workflow **run name** includes `head → base` so a red check names the **culprit branch** in the Actions UI.

### Tier B — `develop` push (integration)

- Run after merge to `develop` (merge queue optional later).
- Full TypeScript + Rust matrix on Ubuntu/Windows; macOS still opt-in unless nightly.

### Tier C — macOS / full platform

- Label PR: **`ci:full-platform`**
- Or wait for **nightly** `full-platform.yml` on `develop` / `master`
- Release PRs to `master` should pass Tier C before merge when Rust/TS surface changed

## Calling out the culprit branch

When a check fails:

1. Open **Actions** → run title shows `PR #N feat/foo → develop` or `Push develop`.
2. Failed job name includes OS suffix, e.g. `Unit Tests (windows-latest)`.
3. Locally reproduce on the **head** branch:  
   `git fetch && git checkout <head-ref> && pnpm run test:ci:local` (full) or scoped Vitest/Cargo.

Optional: subscribe PR checks with Cursor `subscribe_github_ci` on the PR URL after opening.

## Agent / assistant checklist (before push)

1. Branch from latest `develop`: `git fetch origin develop && git checkout -b feat/... origin/develop`
2. Run **targeted** tests for touched areas (not full matrix unless requested).
3. **Push freely** — `.husky/pre-push` does not run CI unless you set `CHAMP_ENABLE_PRE_PUSH=1`. Use targeted tests locally; optional scoped sweep: `pnpm run test:ci:scoped` (paths vs `github/develop`). Full parity before merge: `pnpm run test:ci:local`.
4. Open **draft** PR → `develop`; add `ci:full-platform` if you touched `cli-rs/`, packaging, or macOS-specific paths.
5. Fix failures on **your branch**; do not merge to `develop` until required checks are green.

## Human maintainers

- **Default PR base:** `develop` (repo settings).
- **Required checks on `develop`:** `Lint`, `Type Check`, `Unit Tests`, `Integration Tests`, `E2E Tests`, Rust gates — **exclude** `macOS validation` from required unless using merge queue + nightly policy.
- **`master`:** merge from `develop` via release PR; keep `release.yml` on `master` pushes.

## Related files

- `.github/workflows/ci.yml` — tiers, path filter, macOS gating
- `.github/workflows/full-platform.yml` — informational / nightly macOS
- `scripts/run-local-ci.mjs` — local parity
- `.cursor/rules/integration-branch-ci.mdc` — Cursor agent rule
- `.github/copilot-instructions.md` — GitHub Copilot / agent hosts