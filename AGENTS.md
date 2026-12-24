# Agent instructions (Champ)

Read these before git push, PRs, or CI changes:

1. **[docs/INTEGRATION_BRANCH_CI.md](docs/INTEGRATION_BRANCH_CI.md)** — `develop` integration, CI tiers, macOS opt-in, culprit branch.
2. **[.github/copilot-instructions.md](.github/copilot-instructions.md)** — build/test commands and repo layout.
3. **`.cursor/rules/integration-branch-ci.mdc`** — Cursor always-on rule (same CI/branch policy).

**Short version:** branch from `develop` → draft PR to `develop` → remote CI on the PR only (not every topic push) → macOS via `ci:full-platform` or nightly → fix failures on the PR head branch.