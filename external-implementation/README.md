# External implementation artifacts

This directory stores local helper scripts, one-off implementation bundles, and **operational docs** for work that should **not** live at the repository root.

**Backlog and environment inventory:** [`PENDING_WORK.md`](./PENDING_WORK.md) (open issues, git worktrees, stashes, next steps).

## `scripts/`

Archived `champ-*.sh` helpers (cleanup, TUI UX refresh patches, role-free transcript work). They were moved here so:

- Root-level `/champ-*.sh` stays ignored via `.gitignore`
- Nothing is deleted from prior worktrees or branches
- Scripts remain available for reference or manual replay

These scripts are **not** invoked by CI. Prefer the maintained flows in `README.md`, `install.sh`, and `scripts/run-local-ci.mjs`.