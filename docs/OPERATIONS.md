# Operations, Security & Publishing Guide

Development workflows, unified CLI operations, security checks (SAST/SCA/secrets/licenses), and extension release steps.

## Index

1. [Unified Project CLI (`scripts/champ`)](#unified-project-cli-scriptschamp)
2. [Development Commands](#development-commands)
3. [Observability Dashboard](#observability-dashboard)
4. [Security Checks (SAST, SCA, Secrets, Licenses)](#security-checks-sast-sca-secrets-licenses)
5. [Publishing (VS Code Marketplace & Open VSX)](#publishing-vs-code-marketplace--open-vsx)

---

## Unified Project CLI (`scripts/champ`)

```bash
scripts/champ                         # interactive menu
scripts/champ build                   # compile + package VSIX
scripts/champ install                 # install latest GitHub release VSIX
scripts/champ install build           # build checkout + install VSIX
scripts/champ release                 # build + push + create GitHub release
scripts/champ watch                   # dev watch (extension + webview)
scripts/champ test [unit|int|e2e|all|report]
scripts/champ lint                    # eslint + type-check
scripts/champ version                 # print package version
```

---

## Development Commands

```bash
pnpm install
pnpm run check-types
pnpm run lint
pnpm run test:unit                    # unit suite (vitest.config.ts)
pnpm run test:integration             # integration suite (vitest.integration.config.ts)
pnpm run test:e2e                     # e2e & packaging suite (vitest.e2e.config.ts)
pnpm run compile                      # typecheck + extension/CLI + webview + assets
node esbuild.mjs --production         # minified dist/extension.js & dist/cli.js
```

Note: `.npmignore` ships only `package.json`, `README.md`, `LICENSE`, and `dist/cli.js` in the npm CLI tarball (`prepack` builds `dist/cli.js`). `.vscodeignore` keeps `.champ/**`, `docs/**`, lockfiles, and build/report internals out of the `.vsix`.

---

## Observability Dashboard

Import [`grafana/champ-analytics-dashboard.json`](grafana/champ-analytics-dashboard.json) into Grafana and point Prometheus at ChampServer `/metrics` (authenticated with the `0600` bearer token from `~/.champ`).

---

## Security Checks (SAST, SCA, Secrets, Licenses)

### Local checks

```bash
pnpm audit --audit-level=high                     # dependency audit (prefer pnpm-lock.yaml)
osv-scanner --lockfile=pnpm-lock.yaml             # transitive CVE scan
semgrep --config=p/javascript --config=p/typescript --config=p/security-audit .
gitleaks detect --source . --verbose              # secret scan
pnpm dlx license-checker --onlyAllow 'MIT;Apache-2.0;BSD-2-Clause;BSD-3-Clause;ISC;CC0-1.0;Python-2.0;Unlicense'
pnpm run lint && pnpm run check-types
```

### GitHub CI / Repo Settings

- Enable **Dependabot alerts & security updates** (`.github/dependabot.yml` targeting `npm` weekly).
- Enable **CodeQL** (`javascript-typescript` matrix in `.github/workflows/codeql.yml`).
- Enable **GitHub Secret Scanning** + **Push Protection** under repository security settings.
- Optional `.github/workflows/security.yml` running `pnpm audit`, `google/osv-scanner-action` on `pnpm-lock.yaml`, and `semgrep ci`.
- Protect **`develop`** (integration) with required Tier A/B checks (`Lint`, `Type Check`, `Unit Tests`, Rust gates). See [INTEGRATION_BRANCH_CI.md](INTEGRATION_BRANCH_CI.md).
- Protect **`master`** (release) with the same plus release readiness; macOS via nightly or `ci:full-platform`, not necessarily required on every PR.
- PR review requirement and stale review dismissal on both.

#### Check Runs vs the legacy combined status API

Do not use the legacy combined status endpoint to decide whether a commit is green. Verified on merge commit `89b0eab` (2026-11-25):

```
gh api repos/hellodk/champ/commits/89b0eab/status
→ {"state":"pending","statuses":[],"total_count":0}

gh api repos/hellodk/champ/commits/89b0eab/check-runs
→ 9 check runs, all with conclusion "success"
```

GitHub Actions writes Check Runs, not commit statuses. The legacy endpoint therefore reports `pending` with zero statuses even when every workflow passed. Use `gh pr checks <pr>` or the Check Runs API for release/merge gate decisions.

---

## Publishing (VS Code Marketplace & Open VSX)

### Pre-flight checklist

1. Ensure clean git tree, updated `package.json` version and `CHANGELOG.md`, present `LICENSE`, `README.md`, and $\ge$128×128 PNG at `media/icon.png` (use absolute URLs for README images).
2. Run full verification:
   ```bash
   pnpm run check-types && pnpm run lint && pnpm test && pnpm run package
   pnpm dlx @vscode/vsce package --no-dependencies
   unzip -l champ-<version>.vsix | head -50   # verify dist/, webview-ui/dist/codicons/, media/icon.png; no node_modules or secrets
   code --install-extension ./champ-<version>.vsix --force
   ```

### Publish

- **VS Code Marketplace**: create Azure DevOps PAT (All accessible orgs, **Marketplace → Manage**), register matching publisher ID (`champ-oss`), login (`pnpm dlx @vscode/vsce login <publisher>`), then `pnpm dlx @vscode/vsce publish --no-dependencies` (or via `scripts/champ release` / tagged CI workflow pushing `v*`).
- **Open VSX** (VSCodium / Gitpod / Theia): create account & namespace at open-vsx.org, then `pnpm dlx ovsx publish champ-<version>.vsix -p <OPEN_VSX_TOKEN>`.

### Telemetry & Privacy Rules

Respect `vscode.env.isTelemetryEnabled` and `champ.telemetry.enabled`; never transmit file contents, user names, or PII — only opaque machine-scoped hashes. `user.email` is never accepted as a telemetry field and is stripped from legacy events before export, even when `includeUserIdentity` is set.

### Signed CLI releases

The release workflow signs the `.sha256` file with the private key in the `RELEASE_SIGNING_KEY` repository secret and attaches both `.sha256` and `.sha256.sig` to the release. `champ update` verifies the detached signature against the public key compiled into `src/cli/update-signing.ts`, then checks the tarball digest. A missing, invalid or mismatched signature aborts the update; it never falls back to an unsigned artifact.

To bootstrap or rotate the key, generate a pair, store only the private half in the repository secret, and commit the public half in `src/cli/update-signing.ts` in the same change:

```bash
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out /tmp/champ-release-signing.pem
openssl pkey -in /tmp/champ-release-signing.pem -pubout
gh secret set RELEASE_SIGNING_KEY < /tmp/champ-release-signing.pem
```

### Fleet isolation profile

Set `CHAMP_REQUIRE_OS_ISOLATION=1` (see `deploy/fleet.env.example`) in CI and managed fleets. `run_terminal_cmd` then fails closed when verified bubblewrap isolation is unavailable instead of silently using the local backend.

### Command isolation by platform

| Platform | Default backend | OS-level isolation | `CHAMP_REQUIRE_OS_ISOLATION=1` |
|----------|-----------------|--------------------|--------------------------------|
| **Linux** | Denylist sandbox + timeouts | Bubblewrap when `bwrap` is installed and verified | Fails closed if bubblewrap is missing or fails verification |
| **macOS** | Denylist sandbox + timeouts | Not available today (policy + approval only) | Treat as unavailable; commands use the local backend unless you disable the env flag |
| **Windows** | Denylist sandbox + timeouts (`cmd.exe` / PowerShell) | Not available today | Same as macOS — no bubblewrap equivalent in the default stack |

OS isolation constrains **tool** subprocess I/O and network where supported; it does **not** block HTTP to LLM endpoints in `providers.json`. See [SECURITY_POSITIONING.md](SECURITY_POSITIONING.md) for how this compares to other agents.

### Observability artifacts

`deploy/prometheus/rules.yml` is the portable alert rule set (Watchdog, `champ_up == 0`, error rate and p99 latency). `deploy/k8s/servicemonitor.yaml` and `deploy/k8s/prometheusrule.yaml` wrap the same rules for Prometheus Operator. All three use the `/metrics` names emitted by `MetricsCollector.toPrometheus()`; standalone and docker-compose deployments can scrape the same endpoint with a static target.

---

## Terminal QA (native Ratatui)

Manual smoke checklist before a terminal milestone release:

| Check | Pass criteria |
|-------|----------------|
| Approval diff | `edit_file` / `write_file` show green `+` and red `-` lines; warnings visible on delete |
| Shell preview | `run_terminal_cmd` shows command, cwd, and isolation hint when bubblewrap is active |
| Width | Usable at **80** columns (compact header) and **132** columns (context rail visible ≥100 cols) |
| Tool cards | Collapsed family line in transcript; **Ctrl-E** expands latest card |
| Sessions | **F6** picker resumes a session (**k** deletes file); `champ sessions export --redact <id>` prints scrubbed JSONL |
| Jobs | **F7** lists background jobs; **x** kills selected job; exit TUI terminates workspace jobs |
| Trust modals | **F9** audit tail, **F10** policy snapshot, **F12** doctor |
| Routing | **F8** shows last routing decision; footer doctor dot matches LLM resolution |
| First run | No providers → onboarding overlay; **F1** / Enter runs `champ setup --yes --ollama` |
| Legacy TS fallback | `CHAMP_USE_TS_CLI=1` delegates to legacy `champ-ts` |
