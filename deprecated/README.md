# Deprecated

Quarantined files kept temporarily before removal. Do not use these as sources of truth.

Moved here on 2026-11-29:

- `package-lock.json` — superseded by `pnpm-lock.yaml` (pnpm-only repo).
- `test-reports/` — historical test output; the prescribed path is recreated by the test scripts.
- `.vscode-test/` — downloaded VS Code test runtime cache.
- `champ-2.0.2.vsix` — stale packaged release.
- `graphify-out/2026-11-22`, `graphify-out/2026-11-25`, `graphify-out/2026-11-29` — dated graph snapshots. The active graph stays at `graphify-out/graph.json`.

Not moved:

- `dist/` and `webview-ui/dist/` — these are build outputs referenced by `package.json` (`main`, `bin`), `.npmignore`, `.vscodeignore`, and the e2e tests. Rebuilding recreates them, so quarantining them would break the extension and CLI without removing the need for them.

Review and delete this directory after a few weeks once no rollback is needed.
