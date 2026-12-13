# External implementation artifacts

This directory stores local helper scripts and one-off implementation bundles that should **not** live at the repository root.

## `scripts/`

Archived `champ-*.sh` helpers (cleanup, TUI UX refresh patches, role-free transcript work). They were moved here so:

- Root-level `/champ-*.sh` stays ignored via `.gitignore`
- Nothing is deleted from prior worktrees or branches
- Scripts remain available for reference or manual replay

These scripts are **not** invoked by CI. Prefer the maintained flows in `README.md`, `install.sh`, and `scripts/run-local-ci.mjs`.